//! The ERD tab of a project: the diagram of its tables, the places of the tables the user moved, the export of the
//! structure as text and the problems the doctor finds in it; and the structure of a table or of the whole database,
//! drawn in the chat and in the Structure view of a table.

use std::collections::HashSet;

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::{Download, Json};
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, invalid};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::erd::export::{self, Format};
use crate::erd::layout::{self, Position};
use crate::erd::{self, SchemaTable, doctor};
use crate::http::handlers::project_home::project_page;
use crate::http::handlers::sql_editor::{body, file_error};
use crate::http::handlers::tables::respond;
use crate::models::{DriverConfig, Project, User};
use crate::sql_editor::files::Workspace;
use crate::ssh::Tunnels;
use crate::tables::{Browser, Schemas, TableError, is_read_on_opening, structure};

/// The most places one save holds, and the longest name of a table.
const MAX_POSITIONS: usize = 2000;
const MAX_TABLE_NAME: usize = 255;

/// The ERD tab: the diagram of every table the user may reach, with its columns, keys and indexes, and the list of
/// tables beside it to find one. The tables hidden from the agent stay: only the agent does not see them. The doctor
/// reads the whole structure again, so the diagram is drawn before it answers. A database that doesn't answer leaves
/// the diagram empty, with its reason.
pub async fn index(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Page> {
    let workspace = Workspace::new(&project.path, user.id);
    let connection = project.key();
    let (page, config) = project_page(project, &user).await?;
    let config = config.ok_or_else(|| laravel::abort(404))?;
    let disabled_tables = config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);

    let (tables, schema, out_of_reach, driver, connection_error) =
        match Browser::open_for(&config, &user, &tunnels, &schemas, is_read_on_opening(&config)).await {
            Ok(browser) => {
                let tables = structure::summaries(&browser.schema, disabled_tables, browser.out_of_reach());
                let schema = erd::tables(&browser.schema, browser.out_of_reach());
                let out_of_reach = browser.out_of_reach().to_vec();
                let driver = browser.database.driver().id();

                browser.close().await;

                (tables, schema, out_of_reach, driver, None)
            }
            Err(error) => (
                Vec::new(),
                Vec::new(),
                Vec::new(),
                config.driver_id.id(),
                Some(error.to_string()),
            ),
        };
    let layout = layout::read(&workspace, &out_of_reach).await;
    let diagnosed = schema.clone();

    Ok(inertia::render(
        "projects/erd/index",
        props! {
            "project" => page,
            "tables" => tables,
            "schema" => schema,
            "layout" => layout,
            "connectionError" => connection_error,
            "diagnostics" => inertia::defer(async move || doctor::diagnose(&diagnosed, driver, &connection)),
        },
    ))
}

#[derive(Deserialize)]
struct LayoutInput {
    positions: Option<Value>,
}

/// The places of the tables moved by the user replace the previous ones, kept in their own folder of the project. An
/// empty list lets the diagram lay itself out again.
pub async fn save_layout(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: LayoutInput = body(&request)?;
    let positions = positions(input.positions)?;
    let workspace = Workspace::new(&project.path, user.id);

    if let Err(error) = layout::write(&workspace, &positions).await {
        return file_error("positions", &error);
    }

    let config = config_of(&project).await?;
    let out_of_reach = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(browser) => {
            let out_of_reach = browser.out_of_reach().to_vec();

            browser.close().await;

            out_of_reach
        }
        Err(error) => return respond::<()>(Err(error)),
    };

    Ok(Json(json!({ "data": layout::read(&workspace, &out_of_reach).await })))
}

/// The places of a save, checked like opendb did: each names a distinct table, with numbers, or texts holding numbers,
/// for its coordinates.
fn positions(value: Option<Value>) -> laravel::Result<Vec<Position>> {
    let Some(value) = value else {
        invalid!(positions => "validation.present");
    };
    let Value::Array(items) = value else {
        invalid!(positions => "validation.array");
    };

    if items.len() > MAX_POSITIONS {
        invalid!(positions => json!({ "key": "validation.max.array", "params": { "max": MAX_POSITIONS } }).to_string());
    }

    let mut errors = InvalidInput::new();
    let mut seen = HashSet::new();
    let mut positions = Vec::with_capacity(items.len());

    for (index, item) in items.iter().enumerate() {
        let field = |name: &str| format!("positions.{index}.{name}");
        let table = match item.get("table") {
            None | Some(Value::Null) => {
                errors.add(field("table"), "validation.required".to_owned());
                None
            }
            Some(Value::String(table)) if table.is_empty() => {
                errors.add(field("table"), "validation.required".to_owned());
                None
            }
            Some(Value::String(table)) if table.chars().count() > MAX_TABLE_NAME => {
                errors.add(
                    field("table"),
                    json!({ "key": "validation.max.string", "params": { "max": MAX_TABLE_NAME } }).to_string(),
                );
                None
            }
            Some(Value::String(table)) => {
                if !seen.insert(table.clone()) {
                    errors.add(field("table"), "validation.distinct".to_owned());
                }

                Some(table.clone())
            }
            Some(_) => {
                errors.add(field("table"), "validation.string".to_owned());
                None
            }
        };
        let mut coordinate = |name: &str| match item.get(name) {
            None | Some(Value::Null) => {
                errors.add(field(name), "validation.required".to_owned());
                None
            }
            Some(value) => {
                let number = layout::number(value);

                if number.is_none() {
                    errors.add(field(name), "validation.numeric".to_owned());
                }

                number
            }
        };
        let x = coordinate("x");
        let y = coordinate("y");

        if let (Some(table), Some(x), Some(y)) = (table, x, y) {
            positions.push(Position { table, x, y });
        }
    }

    if !errors.is_empty() {
        return Err(errors.into());
    }

    Ok(positions)
}

#[derive(Deserialize)]
struct ExportInput {
    format: Option<String>,
}

/// The structure of the database written in a text format, downloaded as a file named after the project.
pub async fn export(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Download> {
    let input: ExportInput = body(&request)?;
    let Some(name) = input.format.filter(|format| !format.is_empty()) else {
        invalid!(format => "validation.required");
    };
    let Ok(format) = serde_json::from_value::<Format>(Value::String(name)) else {
        invalid!(format => "validation.enum");
    };
    let config = config_of(&project).await?;
    let tables = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(mut browser) => {
            let mut tables = erd::tables(&browser.schema, browser.out_of_reach());
            // Without its comments, which the user may not be allowed to read, the structure is still exported.
            let comments = export::comments(&mut browser.database).await.unwrap_or_default();

            browser.close().await;
            export::annotate(&mut tables, &comments);

            tables
        }
        Err(error) => return Err(respond::<()>(Err(error)).err().unwrap_or_else(|| laravel::abort(500))),
    };
    let stem = Some(project.name.slug())
        .filter(|slug| !slug.is_empty())
        .unwrap_or_else(|| "database".to_owned());

    Ok(Download::new(
        format!("schema-{stem}.{}", format.extension()),
        export::render(format, &tables),
    )
    .content_type(format!("{}; charset=UTF-8", format.mime_type())))
}

#[derive(Deserialize)]
pub struct TableName {
    table: String,
}

/// Whether the related tables are wanted, and whether the tables hidden from the agent are kept: the chat, where the
/// agent shows a diagram, leaves them out, while the Structure view of Tables, which lists them, keeps them.
#[laravel::query]
pub struct SchemaQuery {
    #[serde(rename = "withRelatedTables")]
    with_related_tables: Option<String>,
    #[serde(rename = "withAgentHiddenTables")]
    with_agent_hidden_tables: Option<String>,
}

/// The structure of every table the diagram of the chat may show.
pub async fn database_schema(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Query(query): Query<SchemaQuery>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let tables = schema_tables(&project, &user, &query, &tunnels, &schemas).await;

    respond(tables)
}

/// The structure of a table, with the tables linked to it by a foreign key when they are asked for.
pub async fn table_schema(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    Query(query): Query<SchemaQuery>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let tables = schema_tables(&project, &user, &query, &tunnels, &schemas)
        .await
        .and_then(|tables| {
            let depth = usize::from(is_true(query.with_related_tables.as_deref()));

            erd::focus(&tables, &name.table, depth).ok_or(TableError::NotFound)
        });

    respond(tables)
}

async fn schema_tables(
    project: &Project,
    user: &User,
    query: &SchemaQuery,
    tunnels: &Tunnels,
    schemas: &Schemas,
) -> Result<Vec<SchemaTable>, TableError> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await
        .map_err(|_| TableError::NotFound)?;
    let browser = Browser::open_for(&config, user, tunnels, schemas, false).await?;
    let mut hidden = browser.out_of_reach().to_vec();

    if !is_true(query.with_agent_hidden_tables.as_deref()) {
        hidden.extend_from_slice(config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice));
    }

    let tables = erd::tables(&browser.schema, &hidden);

    browser.close().await;

    Ok(tables)
}

/// A boolean of the query string, as Laravel reads it.
fn is_true(value: Option<&str>) -> bool {
    matches!(value, Some("1" | "true" | "on" | "yes"))
}

async fn config_of(project: &Project) -> laravel::Result<DriverConfig> {
    DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await
}
