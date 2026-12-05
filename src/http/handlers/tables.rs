//! The Tables page of a project: its tables, and the rows, structure and definition of the one opened. Each endpoint
//! answers with the data of the database, or with the error explaining why it could not be read.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::handlers::project_home::project_page;
use crate::models::{DriverConfig, Project};
use crate::ssh::Tunnels;
use crate::tables::rows::JsonRow;
use crate::tables::view::TableView;
use crate::tables::{Browser, Schemas, TableError, definition, rows, structure};

#[derive(Deserialize)]
pub struct OpenedTable {
    table: Option<String>,
}

#[derive(Deserialize)]
pub struct TableName {
    table: String,
}

/// The row of the detail panel, named by the values of its key, as a JSON object.
#[laravel::query]
pub struct RecordKey {
    key: String,
}

/// The Tables page, with the table opened when one is named. Opening it reads the schema of the database again, so
/// that a table made elsewhere shows up. A database that doesn't answer leaves the list empty, with its reason.
pub async fn index(
    project: Project,
    Params(opened): Params<OpenedTable>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Page> {
    let (page, config) = project_page(project).await?;
    let config = config.ok_or_else(|| laravel::abort(404))?;
    let disabled_tables = config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);

    let (tables, table_structure, connection_error) = match Browser::open(&config, &tunnels, &schemas, true).await {
        Ok(browser) => {
            let tables = structure::summaries(&browser.schema, disabled_tables);
            let table_structure = match &opened.table {
                Some(name) => match browser.table(name) {
                    Ok(table) => Some(structure::structure(&browser.schema, table)),
                    Err(_) => {
                        browser.close().await;

                        return Err(laravel::abort(404));
                    }
                },
                None => None,
            };

            browser.close().await;

            (tables, table_structure, None)
        }
        Err(error) => (Vec::new(), None, Some(error.to_string())),
    };

    Ok(inertia::render(
        "projects/tables/index",
        props! {
            "project" => page,
            "tables" => tables,
            "table" => opened.table,
            "structure" => table_structure,
            "connectionError" => connection_error,
        },
    ))
}

pub async fn rows(
    project: Project,
    Params(name): Params<TableName>,
    Query(view): Query<TableView>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let view = view.checked()?;

    browse(project, &tunnels, &schemas, async |browser| {
        rows::page(browser, &name.table, &view).await
    })
    .await
}

/// The number of rows of the view, read apart from them: counting a large table is slow, and must not delay its rows.
pub async fn count(
    project: Project,
    Params(name): Params<TableName>,
    Query(view): Query<TableView>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let view = view.checked()?;

    browse(project, &tunnels, &schemas, async |browser| {
        rows::count(browser, &name.table, &view).await
    })
    .await
}

pub async fn structure(
    project: Project,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    browse(project, &tunnels, &schemas, async |browser| {
        Ok(structure::structure(&browser.schema, browser.table(&name.table)?))
    })
    .await
}

/// The columns, keys and indexes of a table, unfolded in the list of tables before it is opened.
pub async fn outline(
    project: Project,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    browse(project, &tunnels, &schemas, async |browser| {
        Ok(structure::outline(browser.table(&name.table)?))
    })
    .await
}

pub async fn definition(
    project: Project,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    browse(project, &tunnels, &schemas, async |browser| {
        Ok(json!({ "sql": definition::definition(browser, &name.table).await? }))
    })
    .await
}

/// A row with the rows it references and the number of rows referencing it, for the detail panel.
pub async fn record(
    project: Project,
    Params(name): Params<TableName>,
    Query(record): Query<RecordKey>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let key: JsonRow = serde_json::from_str(&record.key).unwrap_or_default();

    browse(project, &tunnels, &schemas, async |browser| {
        rows::record(browser, &name.table, &key, &[]).await
    })
    .await
}

/// Run the reading on the project's database, then close the connection.
async fn browse<T: Serialize>(
    project: Project,
    tunnels: &Tunnels,
    schemas: &Schemas,
    read: impl AsyncFnOnce(&mut Browser) -> Result<T, TableError>,
) -> laravel::Result<Json<Value>> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;

    let result = match Browser::open(&config, tunnels, schemas, false).await {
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
fn respond<T: Serialize>(result: Result<T, TableError>) -> laravel::Result<Json<Value>> {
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
    }
}
