//! The Tables page of a project: its tables, and the rows, structure and definition of the one opened. Each endpoint
//! answers with the data of the database, or with the error explaining why it could not be read.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::Json;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, invalid};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::http::handlers::project_home::project_page;
use crate::http::handlers::sql_editor::completion;
use crate::models::{DriverConfig, Project, User};
use crate::privileges::{Privilege, TableAccess};
use crate::ssh::Tunnels;
use crate::tables::changes::{self, Change, ChangesError, MAX_CHANGES};
use crate::tables::record_form::{RecordError, RecordForm};
use crate::tables::rows::JsonRow;
use crate::tables::view::TableView;
use crate::tables::{Browser, Schemas, TableError, definition, is_read_on_opening, rows, structure};

#[derive(Deserialize)]
pub struct OpenedTable {
    table: Option<String>,
}

#[derive(Deserialize)]
pub struct TableName {
    pub(crate) table: String,
}

/// The row of the detail panel, named by the values of its key, as a JSON object.
#[laravel::query]
pub struct RecordKey {
    key: String,
}

/// The Tables page, with the table opened when one is named. Opening it reads the schema of the database again, so
/// that a table made elsewhere shows up. A database that doesn't answer leaves the list empty, with its reason. The
/// columns of every table, for the completion of the consoles, are sent once the page is shown.
pub async fn index(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(opened): Params<OpenedTable>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Page> {
    let access = TableAccess::of(&user, &project.key()).await?;
    let (page, config) = project_page(project, &user).await?;
    let config = config.ok_or_else(|| laravel::abort(404))?;
    let disabled_tables = config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);

    let (tables, table_structure, schema, connection_error) =
        match Browser::open_as(&config, access, &tunnels, &schemas, is_read_on_opening(&config)).await {
            Ok(browser) => {
                let tables = structure::summaries(&browser.schema, disabled_tables, browser.out_of_reach());
                let table_structure = match &opened.table {
                    Some(name) => match browser.table(name) {
                        Ok(table) if !browser.is_out_of_reach(name) => {
                            if let Err(TableError::Denied(denial)) = browser.require(Privilege::Select, Some(name)) {
                                browser.close().await;

                                return Err(laravel::abort_with(403, denial.message()));
                            }

                            Some(structure::structure(&browser.schema, table))
                        }
                        _ => {
                            browser.close().await;

                            return Err(laravel::abort(404));
                        }
                    },
                    None => None,
                };

                let schema = browser.visible_schema();

                browser.close().await;

                (tables, table_structure, Some(schema), None)
            }
            Err(error) => (Vec::new(), None, None, Some(error.to_string())),
        };

    Ok(inertia::render(
        "projects/tables/index",
        props! {
            "project" => page,
            "tables" => tables,
            "table" => opened.table,
            "structure" => table_structure,
            "connectionError" => connection_error,
            "completion" => inertia::defer(async move || completion(schema.as_deref())),
        },
    ))
}

pub async fn rows(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    Query(view): Query<TableView>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let view = view.checked()?;

    browse(project, &user, &tunnels, &schemas, async |browser| {
        browser.require(Privilege::Select, Some(&name.table))?;

        rows::page(browser, &name.table, &view).await
    })
    .await
}

/// The number of rows of the view, read apart from them: counting a large table is slow, and must not delay its rows.
pub async fn count(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    Query(view): Query<TableView>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let view = view.checked()?;

    browse(project, &user, &tunnels, &schemas, async |browser| {
        browser.require(Privilege::Select, Some(&name.table))?;

        rows::count(browser, &name.table, &view).await
    })
    .await
}

pub async fn structure(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    browse(project, &user, &tunnels, &schemas, async |browser| {
        browser.require(Privilege::Select, Some(&name.table))?;

        Ok(structure::structure(&browser.schema, browser.table(&name.table)?))
    })
    .await
}

/// The columns, keys and indexes of a table, unfolded in the list of tables before it is opened.
pub async fn outline(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    browse(project, &user, &tunnels, &schemas, async |browser| {
        browser.require(Privilege::Select, Some(&name.table))?;

        Ok(structure::outline(browser.table(&name.table)?))
    })
    .await
}

pub async fn definition(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    browse(project, &user, &tunnels, &schemas, async |browser| {
        browser.require(Privilege::Select, Some(&name.table))?;

        Ok(json!({ "sql": definition::definition(browser, &name.table).await? }))
    })
    .await
}

/// A row with the rows it references and the number of rows referencing it, for the detail panel.
pub async fn record(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    Query(record): Query<RecordKey>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let key: JsonRow = serde_json::from_str(&record.key).unwrap_or_default();

    browse(project, &user, &tunnels, &schemas, async |browser| {
        browser.require(Privilege::Select, Some(&name.table))?;

        let hidden = browser.out_of_reach().to_vec();

        rows::record(browser, &name.table, &key, &hidden).await
    })
    .await
}

/// The form adding a row to the table: a field for each column the user may fill.
pub async fn record_form(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    browse(project, &user, &tunnels, &schemas, async |browser| {
        browser.require(Privilege::Insert, Some(&name.table))?;

        Ok(RecordForm::of(browser.table(&name.table)?))
    })
    .await
}

/// Add a row filled in the form of the table, and give it as the database wrote it.
pub async fn store_record(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: Map<String, Value> = request.json().unwrap_or_default();

    edit(project, &user, &tunnels, &schemas, async |browser| {
        browser.require(Privilege::Insert, Some(&name.table))?;

        let form = RecordForm::of(browser.table(&name.table)?);
        let values = match form.validate(&mut browser.database, &input).await {
            Ok(values) => values,
            Err(RecordError::Invalid(errors)) => return Err(ChangesError::Invalid(errors)),
            Err(RecordError::Table(error)) => return Err(error.into()),
        };

        Ok(json!({ "values": form.insert(&mut browser.database, &values).await? }))
    })
    .await
}

/// The statement each change of the grid would run, once they are all valid.
pub async fn preview_changes(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input = changes_of(&request)?;

    edit(project, &user, &tunnels, &schemas, async |browser| {
        changes::require_privileges(browser, &name.table, &input)?;

        let table = browser.table(&name.table)?.clone();
        let family = browser.database.family();
        let validated = changes::validate(&mut browser.database, &table, input).await?;
        let statements: Vec<String> = validated
            .iter()
            .map(|change| changes::readable(family, &table.name, change))
            .collect();

        Ok(json!({ "statements": statements }))
    })
    .await
}

/// Apply the changes of the grid in one transaction, and give the number of rows inserted, updated and deleted.
pub async fn apply_changes(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input = changes_of(&request)?;

    edit(project, &user, &tunnels, &schemas, async |browser| {
        changes::require_privileges(browser, &name.table, &input)?;

        let table = browser.table(&name.table)?.clone();
        let validated = changes::validate(&mut browser.database, &table, input).await?;

        Ok(json!(
            changes::apply(&mut browser.database, &table.name, &validated).await?
        ))
    })
    .await
}

/// The changes of the body: a list of at most [`MAX_CHANGES`], each an insert, an update or a deletion. The body is
/// read as sent, so that the values keep their spaces and an empty text isn't taken for NULL.
fn changes_of(request: &Request) -> laravel::Result<Vec<Change>> {
    let body: Value = request
        .content()
        .and_then(|body| serde_json::from_slice(body).ok())
        .unwrap_or_default();
    let list = body["changes"].as_array().filter(|list| !list.is_empty());

    let Some(list) = list else {
        invalid!(changes => "requests.changes.required");
    };

    if list.len() > MAX_CHANGES {
        invalid!(changes => json!({ "key": "requests.changes.max", "params": { "max": MAX_CHANGES } }).to_string());
    }

    let mut errors = InvalidInput::new();
    let mut changes = Vec::with_capacity(list.len());

    for (index, item) in list.iter().enumerate() {
        match serde_json::from_value::<Change>(item.clone()) {
            Ok(change) => changes.push(change),
            Err(_) => {
                errors.add(format!("changes.{index}.type"), "validation.in");
            }
        }
    }

    if errors.is_empty() {
        Ok(changes)
    } else {
        Err(errors.into())
    }
}

/// Run the change on the project's database, then close the connection. Refused values come back as the errors of
/// their fields, and a change the database refused as the error of that change.
async fn edit(
    project: Project,
    user: &User,
    tunnels: &Tunnels,
    schemas: &Schemas,
    change: impl AsyncFnOnce(&mut Browser) -> Result<Value, ChangesError>,
) -> laravel::Result<Json<Value>> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let access = TableAccess::of(user, &project.key()).await?;

    let result = match Browser::open_as(&config, access, tunnels, schemas, false).await {
        Ok(mut browser) => {
            let result = change(&mut browser).await;

            browser.close().await;

            result
        }
        Err(error) => Err(error.into()),
    };

    match result {
        Ok(data) => Ok(Json(json!({ "data": data }))),
        Err(ChangesError::Invalid(messages)) => {
            let mut errors = InvalidInput::new();

            for (field, message) in messages {
                errors.add(field, message);
            }

            Err(errors.into())
        }
        Err(ChangesError::Failed(index, message)) => invalid!(format!("changes.{index}") => message),
        Err(ChangesError::Table(error)) => respond::<Value>(Err(error)),
    }
}

/// Run the reading on the project's database, then close the connection.
async fn browse<T: Serialize>(
    project: Project,
    user: &User,
    tunnels: &Tunnels,
    schemas: &Schemas,
    read: impl AsyncFnOnce(&mut Browser) -> Result<T, TableError>,
) -> laravel::Result<Json<Value>> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let access = TableAccess::of(user, &project.key()).await?;

    let result = match Browser::open_as(&config, access, tunnels, schemas, false).await {
        Ok(mut browser) => {
            let result = read(&mut browser).await;

            browser.close().await;

            result
        }
        Err(error) => Err(error),
    };

    respond(result)
}

/// The data, or the error of the database shaped as a validation error, so that the page shows it where it belongs.
pub(crate) fn respond<T: Serialize>(result: Result<T, TableError>) -> laravel::Result<Json<Value>> {
    let message = |key: &str, params: Value| json!({ "key": key, "params": params }).to_string();

    match result {
        Ok(data) => Ok(Json(json!({ "data": data }))),
        Err(TableError::NotFound) => Err(laravel::abort_with(
            404,
            message("tables.errors.table_not_found", json!({})),
        )),
        Err(TableError::Connection(error)) => invalid!(connection => error.to_string()),
        Err(TableError::UnknownColumn { column, table }) => {
            invalid!(query => message("tables.errors.unknown_column", json!({ "column": column, "table": table })))
        }
        Err(TableError::InvalidKey { table, columns }) => {
            invalid!(key => message("database.records.invalid_key", json!({ "table": table, "columns": columns })))
        }
        Err(TableError::RecordNotFound { table, key }) => {
            invalid!(key => message("database.records.not_found", json!({ "table": table, "key": key })))
        }
        Err(TableError::Query(reason)) => invalid!(query => reason),
        Err(TableError::Denied(denial)) => Err(laravel::abort_with(403, denial.message())),
    }
}
