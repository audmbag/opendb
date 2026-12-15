//! The exports of the Tables page: chosen tables of the database as a SQL script or CSV files, compressed, or the rows of
//! the view of a table as CSV or JSON. Both are downloaded, never kept.

use std::sync::Arc;

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::{Download, File};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::validation::invalid;
use serde::Deserialize;

use crate::exports::{self, Compression, Destination, ExportFormat, Parts};
use crate::http::handlers::imports::refused;
use crate::http::handlers::sql_editor::body;
use crate::models::{DriverConfig, Project, User};
use crate::privileges::Privilege;
use crate::query_console::export::ResultFormat;
use crate::ssh::Tunnels;
use crate::tables::view::TableView;
use crate::tables::{Browser, Schemas, TableError, query, rows};

#[derive(Deserialize)]
pub struct TableName {
    table: String,
}

#[derive(Deserialize)]
struct ExportedTable {
    name: String,
    #[serde(default = "yes")]
    schema: bool,
    #[serde(default = "yes")]
    data: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct DatabaseExportInput {
    #[serde(default)]
    tables: Vec<ExportedTable>,
    #[serde(default)]
    format: String,
    #[serde(default)]
    compression: String,
}

/// The chosen tables of the database written to a file, downloaded then deleted. Each table needs EXPORT.
pub async fn database(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<File> {
    let input: DatabaseExportInput = body(&request)?;

    if input.tables.is_empty() {
        invalid!(tables => "validation.required");
    }

    let Some(format) = ExportFormat::named(&input.format) else {
        invalid!(format => "validation.in");
    };
    let Some(compression) = Compression::named(&input.compression) else {
        invalid!(compression => "validation.in");
    };
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let mut browser = Browser::open_for(&config, &user, &tunnels, &schemas, false)
        .await
        .map_err(refused)?;
    let allowed = input.tables.iter().try_for_each(|table| {
        if browser.is_out_of_reach(&table.name) {
            return Err(TableError::NotFound);
        }

        browser.table(&table.name)?;
        browser.require(Privilege::Export, Some(&table.name))
    });

    if let Err(error) = allowed {
        browser.close().await;

        return Err(refused(error));
    }

    let asked: Vec<(String, Parts)> = input
        .tables
        .into_iter()
        .map(|table| {
            (
                table.name,
                Parts {
                    schema: table.schema && format == ExportFormat::Sql,
                    data: table.data,
                },
            )
        })
        .collect();
    let schema = Arc::clone(&browser.schema);
    let hidden = browser.out_of_reach().to_vec();
    // A folder per download: two exports of the same second would otherwise share their file name.
    let root = std::env::temp_dir().join(format!("opendb-download-{}", Ulid::new()));
    let destination = Destination::of(&root.to_string_lossy(), user.id);
    let exported = match exports::select(&schema, &asked, &hidden) {
        Ok(selected) => {
            exports::export_tables(
                &mut browser.database,
                &schema,
                &selected,
                format,
                compression,
                &destination,
                &exports::database_name(&config.settings()),
            )
            .await
        }
        Err(error) => Err(error),
    };

    browser.close().await;

    let moved = match exported {
        Ok(exported) => {
            let archive = root.join(&exported.path);
            let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let file = std::env::temp_dir().join(format!("opendb-download-{}-{name}", Ulid::new()));

            tokio::fs::rename(&archive, &file).await.map(|()| (file, name))
        }
        Err(error) => {
            let _ = tokio::fs::remove_dir_all(&root).await;

            invalid!(export => error.translatable());
        }
    };
    let _ = tokio::fs::remove_dir_all(&root).await;
    let (file, name) = moved.map_err(|_| laravel::abort(500))?;

    Ok(File::download(file).name(name).delete_after_send())
}

#[laravel::query]
pub struct TableExportFormat {
    #[default]
    format: String,
}

/// Every row of the view of the table, its filters and its order, as CSV or JSON.
pub async fn table(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    Query(view): Query<TableView>,
    Query(export): Query<TableExportFormat>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Download> {
    let view = view.checked()?;
    let format = match export.format.as_str() {
        "" => ResultFormat::Csv,
        format => match ResultFormat::named(format) {
            Some(format) => format,
            None => invalid!(format => "validation.in"),
        },
    };
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let browser = Browser::open_for(&config, &user, &tunnels, &schemas, false)
        .await
        .map_err(refused)?;
    let prepared = browser.table(&name.table).cloned().and_then(|table| {
        browser.require(Privilege::Select, Some(&table.name))?;
        browser.require(Privilege::Export, Some(&table.name))?;

        let statement = query::all(browser.database.family(), &table, &view)?;

        Ok((table, statement))
    });
    let (table, statement) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            browser.close().await;

            return Err(refused(error));
        }
    };
    let file_name = format!("{}.{}", table.name, format.extension());

    Ok(Download::try_stream(
        file_name,
        rows::export(browser.database, table, statement, format),
    ))
}
