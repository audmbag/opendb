//! The structure of the tables of a project: create one, change it, move one of its columns, rename it, empty it, copy
//! it or drop it, and the assistant proposing a new one.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::db::{AnyConnection, DatabaseManager};
use laravel::http::Json;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, invalid};
use serde::Deserialize;
use serde::Serialize;
use serde_json::{Value, json};

use crate::designer::assistant::{self, SuggestRequest};
use crate::designer::validator::IDENTIFIER;
use crate::designer::{self, DesignError, operations};
use crate::http::handlers::conversations::selected_provider;
use crate::http::handlers::query_console::toolbox_for;
use crate::http::handlers::tables::respond;
use crate::models::{DriverConfig, Project, User};
use crate::privileges::{self, Privilege, TableAccess};
use crate::ssh::Tunnels;
use crate::tables::{Browser, Schemas, TableError};

#[derive(Deserialize)]
pub struct TableName {
    table: String,
}

/// What the endpoints need to reach the database of the project.
pub struct Services {
    pub tunnels: Inject<Tunnels>,
    pub schemas: Inject<Schemas>,
    pub database: Inject<DatabaseManager>,
}

/// The structure of the table, as the designer edits it.
pub async fn show(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
) -> laravel::Result<Response> {
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, false, async |browser, connection| {
        designer::design(browser, connection, &name.table).await
    })
    .await
}

/// The statements creating the table, shown before it is created.
pub async fn preview_create(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let input = body(&request);
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, false, async |browser, connection| {
        let statements = designer::preview(browser, connection, None, &input).await?;

        Ok(json!({ "statements": statements }))
    })
    .await
}

pub async fn store(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let input = body(&request);
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, true, async |browser, connection| {
        let statements = designer::apply(browser, connection, None, &input).await?;

        Ok(json!({ "statements": statements }))
    })
    .await
}

/// The statements changing the table, shown before they run.
pub async fn preview_update(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let input = body(&request);
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, false, async |browser, connection| {
        let statements = designer::preview(browser, connection, Some(&name.table), &input).await?;

        Ok(json!({ "statements": statements }))
    })
    .await
}

pub async fn update(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let input = body(&request);
    let services = Services {
        tunnels,
        schemas,
        database,
    };
    let renamed = input["name"]
        .as_str()
        .filter(|renamed| *renamed != name.table)
        .map(str::to_owned);

    let response = on_database(&project, &user, &services, true, async |browser, connection| {
        let statements = designer::apply(browser, connection, Some(&name.table), &input).await?;

        Ok(json!({ "statements": statements }))
    })
    .await?;

    // The privileges on the table follow it once renamed by the designer.
    if let Some(renamed) = renamed
        && response.status().is_success()
    {
        privileges::rename_table(&project, &name.table, &renamed).await?;
    }

    Ok(response)
}

/// A column of the table and the one it is moved after, none to make it the first one.
#[derive(Deserialize)]
pub struct ColumnMove {
    #[serde(default)]
    column: Option<String>,
    #[serde(default)]
    after: Option<String>,
}

fn column_move(request: &Request) -> laravel::Result<(String, Option<String>)> {
    let input: ColumnMove = serde_json::from_value(body(request)).unwrap_or(ColumnMove {
        column: None,
        after: None,
    });

    match input.column.filter(|column| !column.is_empty()) {
        Some(column) => Ok((column, input.after.filter(|after| !after.is_empty()))),
        None => invalid!(column => "validation.required"),
    }
}

/// The statements moving a column of the table, shown before they run.
pub async fn preview_column_move(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let (column, after) = column_move(&request)?;
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, false, async |browser, connection| {
        let statements =
            designer::preview_column_move(browser, connection, &name.table, &column, after.as_deref()).await?;

        Ok(json!({ "statements": statements }))
    })
    .await
}

pub async fn move_column(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let (column, after) = column_move(&request)?;
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, true, async |browser, connection| {
        let statements = designer::move_column(browser, connection, &name.table, &column, after.as_deref()).await?;

        Ok(json!({ "statements": statements }))
    })
    .await
}

/// The new name given to a table, or to its copy, and whether the copy takes its rows.
fn new_name(request: &Request) -> laravel::Result<(String, bool)> {
    let input = body(request);
    let name = input["name"].as_str().unwrap_or_default().trim().to_owned();

    if name.is_empty() {
        invalid!(name => "validation.required");
    }

    if name.chars().count() > 64 {
        invalid!(name => json!({ "key": "validation.max.string", "params": { "max": 64 } }).to_string());
    }

    if !IDENTIFIER.is_match(&name) {
        invalid!(name => "requests.identifier");
    }

    Ok((name, input["withRows"].as_bool().unwrap_or(true)))
}

pub async fn rename(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(table): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let (name, _) = new_name(&request)?;
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    let response = on_database(&project, &user, &services, true, async |browser, connection| {
        operations::rename(browser, connection, &table.table, &name).await?;

        Ok(json!({ "name": name }))
    })
    .await?;

    if response.status().is_success() {
        privileges::rename_table(&project, &table.table, &name).await?;
    }

    Ok(response)
}

pub async fn duplicate(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(table): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let (name, with_rows) = new_name(&request)?;
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, true, async |browser, connection| {
        operations::duplicate(browser, connection, &table.table, &name, with_rows).await?;

        Ok(json!({ "name": name }))
    })
    .await
}

/// Delete every row of the table and start its identifiers again.
pub async fn truncate(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(table): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
) -> laravel::Result<Response> {
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, false, async |browser, connection| {
        let deleted = operations::truncate(browser, connection, &table.table).await?;

        Ok(json!({ "deleted": deleted }))
    })
    .await
}

pub async fn destroy(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(table): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
) -> laravel::Result<Response> {
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    let response = on_database(&project, &user, &services, true, async |browser, connection| {
        operations::drop(browser, connection, &table.table).await?;

        Ok(json!({ "dropped": table.table }))
    })
    .await?;

    // A new table of the same name does not inherit the privileges on this one.
    if response.status().is_success() {
        privileges::forget_table(&project, &table.table).await?;
    }

    Ok(response)
}

/// The new table the user describes in the designer, proposed by the agent to fill its form. Nothing runs, and only
/// the tables the agent may read are named to it.
pub async fn design(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    request: Request,
) -> laravel::Result<Response> {
    let input = body(&request);
    let text = |name: &str| input[name].as_str().unwrap_or_default().to_owned();
    let mut errors = InvalidInput::new();

    for field in ["provider", "model", "prompt"] {
        if text(field).trim().is_empty() {
            errors.add(field, "validation.required");
        }
    }

    if text("prompt").chars().count() > 2000 {
        errors.add(
            "prompt",
            json!({ "key": "validation.max.string", "params": { "max": 2000 } }).to_string(),
        );
    }

    if !errors.is_empty() {
        return Err(errors.into());
    }

    let provider = selected_provider(&text("provider"), &text("model")).await?;
    let config = project_config(&project).await?;
    let toolbox = toolbox_for(&config, &user, &tunnels, &schemas).await?;
    let form = form_of(&input["form"]);
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, false, async |browser, connection| {
        browser.require(Privilege::Create, None)?;

        let disabled = config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);
        let tables: Vec<String> = browser
            .visible_tables()
            .map(|table| table.name.clone())
            .filter(|name| !disabled.contains(name))
            .collect();
        let hidden: Vec<String> = browser
            .schema
            .tables
            .iter()
            .map(|table| table.name.clone())
            .filter(|name| !tables.contains(name))
            .collect();
        let suggestion = assistant::suggest(
            SuggestRequest {
                driver: config.driver_id,
                prompt: &text("prompt"),
                form: &form,
                tables: &tables,
                hidden: &hidden,
                locale: input["locale"].as_str(),
            },
            connection,
            &provider,
            &text("model"),
            toolbox,
        )
        .await;

        match suggestion {
            Ok(suggestion) => Ok(serde_json::to_value(suggestion).unwrap_or_default()),
            Err(error) => Err(DesignError::Invalid(vec![("ai".to_owned(), error.0.to_string())])),
        }
    })
    .await
}

/// What the form of the designer holds, read by the agent only: the proposal it makes is checked on its own.
fn form_of(form: &Value) -> Value {
    let Some(form) = form.as_object() else {
        return json!({});
    };

    Value::Object(
        form.iter()
            .filter(|(key, _)| ["name", "columns", "primaryKey", "indexes", "foreignKeys"].contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

/// The body of the request, read as sent, so that the values keep their spaces.
fn body(request: &Request) -> Value {
    request
        .content()
        .and_then(|body| serde_json::from_slice(body).ok())
        .unwrap_or_default()
}

pub(crate) async fn project_config(project: &Project) -> laravel::Result<DriverConfig> {
    DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await
}

/// Run the work on the database of the project, as the user reaches it, then close the connections. After a change of
/// structure, the schema kept for the pages is read again.
pub(crate) async fn on_database<T: Serialize>(
    project: &Project,
    user: &User,
    services: &Services,
    changes_structure: bool,
    work: impl AsyncFnOnce(&Browser, &AnyConnection) -> Result<T, DesignError>,
) -> laravel::Result<Response> {
    let config = project_config(project).await?;
    let access = TableAccess::of(user, &project.key()).await?;
    let mut browser = match Browser::open_as(&config, access, &services.tunnels, &services.schemas, false).await {
        Ok(browser) => browser,
        Err(error) => return respond::<()>(Err(error)).map(IntoResponse::into_response),
    };
    let connection = match config.settings().connect(&services.database, &services.tunnels).await {
        Ok(connection) => connection,
        Err(error) => {
            browser.close().await;

            return respond::<()>(Err(TableError::Connection(error))).map(IntoResponse::into_response);
        }
    };

    let result = work(&browser, &connection).await;

    connection.close().await;

    if changes_structure {
        let _ = browser.refresh(&config, &services.schemas).await;
    }

    browser.close().await;

    answer(result)
}

/// The data, or why the designer did nothing: refused values as the errors of their fields, and a statement the
/// database refused as the error of the design, with the statement.
fn answer<T: Serialize>(result: Result<T, DesignError>) -> laravel::Result<Response> {
    match result {
        Ok(data) => Ok(Json(json!({ "data": data })).into_response()),
        Err(DesignError::Invalid(messages)) => {
            let mut errors = InvalidInput::new();

            for (field, message) in messages {
                errors.add(field, message);
            }

            Err(errors.into())
        }
        Err(DesignError::Failed { statement, message }) => Ok(Json(json!({
            "message": message,
            "errors": { "design": [message] },
            "statement": statement,
        }))
        .with_status(422)),
        Err(DesignError::Table(error)) => respond::<()>(Err(error)).map(IntoResponse::into_response),
    }
}
