//! The imports of the Tables page: a SQL script run in the database, sent as a file or typed, or the lines of a CSV file
//! added to a table.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::{Json, UploadedFile};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::http::handlers::tables::respond;
use crate::imports::csv::{self, CsvOptions};
use crate::imports::file;
use crate::imports::script::{self, ImportMode, Statements};
use crate::models::{DriverConfig, Project, User};
use crate::privileges::Privilege;
use crate::ssh::Tunnels;
use crate::tables::{Browser, Schemas, TableError};

#[derive(serde::Deserialize)]
pub struct TableName {
    table: String,
}

#[laravel::input]
#[validate(authenticated)]
pub struct ScriptInput {
    pub file: Option<UploadedFile>,
    pub sql: Option<String>,
    #[validate(
        required.message("validation.required"),
        one_of("transaction", "stop", "continue").message("validation.in"),
    )]
    pub mode: String,
}

/// Run a SQL script in the database, sent as a file (`.sql`, `.sql.gz` or `.zip`) or typed in the form. Each statement
/// is checked like in the console before it runs. A file is read once whole before, so that a file that can't be read
/// runs nothing, then again while its statements run.
pub async fn script(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<ScriptInput>,
) -> laravel::Result<Json<Value>> {
    let Some(mode) = ImportMode::named(&input.mode) else {
        invalid!(mode => "validation.in");
    };
    match (&input.file, &input.sql) {
        (Some(upload), _) => check(upload, "sql").await?,
        (None, Some(sql)) if !sql.trim().is_empty() => {}
        (None, _) => invalid!(sql => "validation.required"),
    }

    let config = config_of(&project).await?;
    let mut browser = open(&config, &user, &tunnels, &schemas).await?;

    if let Err(error) = browser.require(Privilege::Import, None) {
        browser.close().await;

        return Err(refused(error));
    }

    let family = browser.database.family();
    let mut statements = match (&input.file, &input.sql) {
        (Some(upload), _) => Statements::file(upload.path().to_owned(), upload.client_name().to_owned(), family),
        (None, sql) => Statements::typed(sql.as_deref().unwrap_or_default(), family),
    };
    let report = script::run(&mut browser, &mut statements, mode).await;

    // The script may have changed the structure of the database: the pages reading it later see the new one.
    if report.as_ref().is_ok_and(|report| report.executed > 0) {
        let _ = browser.refresh(&config, &schemas).await;
    }

    browser.close().await;

    match report {
        Ok(report) if report.statements == 0 => {
            invalid!(sql => json!({ "key": "imports.errors.empty_script" }).to_string())
        }
        Ok(report) => Ok(Json(json!({ "data": report }))),
        Err(message) => invalid!(import => message),
    }
}

#[laravel::input]
#[validate(authenticated)]
#[serde(rename_all = "camelCase")]
pub struct CsvInput {
    #[validate(required.message("validation.required"))]
    pub file: Option<UploadedFile>,
    /// The table column of each column of the file, none to leave it out. None at all for a compressed file, whose
    /// beginning the page could not read: the columns of the file go to the columns of the same names.
    #[serde(default)]
    pub mapping: Vec<Option<String>>,
    #[validate(
        required.message("validation.required"),
        one_of(",", ";", "|", "tab").message("validation.in"),
    )]
    pub delimiter: String,
    #[serde(default)]
    pub header: bool,
    #[serde(default)]
    pub empty_as_null: bool,
    #[serde(default)]
    pub replace: bool,
}

/// Add the lines of a CSV file to the table, each column of the file going to the column the user mapped it to. Every
/// line is kept, or none.
pub async fn csv(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<CsvInput>,
) -> laravel::Result<Json<Value>> {
    let Some(upload) = &input.file else {
        invalid!(file => "validation.required");
    };
    let options = CsvOptions {
        delimiter: match input.delimiter.as_str() {
            "tab" => b'\t',
            delimiter => delimiter.as_bytes()[0],
        },
        header: input.header,
        empty_as_null: input.empty_as_null,
        replace: input.replace,
    };
    let config = config_of(&project).await?;
    let mut browser = open(&config, &user, &tunnels, &schemas).await?;
    let mut privileges = vec![Privilege::Import, Privilege::Insert];

    if input.replace {
        privileges.push(Privilege::Delete);
    }

    let checked = browser.table(&name.table).cloned().and_then(|table| {
        privileges
            .into_iter()
            .try_for_each(|privilege| browser.require(privilege, Some(&table.name)))
            .map(|()| table)
    });
    let table = match checked {
        Ok(table) => table,
        Err(error) => {
            browser.close().await;

            return Err(refused(error));
        }
    };
    let columns: Vec<&str> = table.columns.iter().map(|column| column.name.as_str()).collect();
    let mapping = match input.mapping.is_empty() {
        true => {
            let path = upload.path().to_owned();
            let name = upload.client_name().to_owned();
            let first = tokio::task::spawn_blocking(move || csv::first_line(&path, &name, options))
                .await
                .map_err(|_| laravel::abort(500))?;

            match first {
                Ok(first) => csv::mapping_by_names(&columns, &first, options.header),
                Err(message) => {
                    browser.close().await;

                    invalid!(file => message);
                }
            }
        }
        false => input.mapping,
    };

    if let Err(message) = csv::check_mapping(&columns, &mapping) {
        browser.close().await;

        invalid!(mapping => message);
    }

    let rows = csv::rows(upload.path().to_owned(), upload.client_name().to_owned(), options);
    let report = csv::import(&mut browser.database, &table.name, rows, &mapping, options).await;

    browser.close().await;

    match report {
        Ok(report) => Ok(Json(json!({ "data": report }))),
        Err(message) => invalid!(import => message),
    }
}

/// Refuse the uploaded file that can't be read whole: not unpacked, past the limit, or not in UTF-8.
async fn check(upload: &UploadedFile, extension: &'static str) -> laravel::Result<()> {
    let path = upload.path().to_owned();
    let name = upload.client_name().to_owned();
    let read = tokio::task::spawn_blocking(move || file::read_text(&path, &name, extension, |_| true))
        .await
        .map_err(|_| laravel::abort(500))?;

    match read {
        Ok(()) => Ok(()),
        Err(message) => invalid!(file => message),
    }
}

async fn config_of(project: &Project) -> laravel::Result<DriverConfig> {
    DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await
}

async fn open(config: &DriverConfig, user: &User, tunnels: &Tunnels, schemas: &Schemas) -> laravel::Result<Browser> {
    Browser::open_for(config, user, tunnels, schemas, false)
        .await
        .map_err(refused)
}

/// The error of the database or of the privileges, shaped as the other endpoints of the Tables page shape it.
pub(crate) fn refused(error: TableError) -> laravel::Error {
    respond::<()>(Err(error)).err().unwrap_or_else(|| laravel::abort(500))
}
