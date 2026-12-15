//! The exports of the agent: tables of the project's database as an SQL dump or as CSV files, or the rows of a query as
//! CSV, compressed into an archive of the exports folder of the user, `.opendb/users/{id}/exports`, which mails attach.

mod archive;
mod csv;
pub mod settings;
mod sql;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use laravel::db::sqlx;
use laravel::prelude::Enum;
use laravel::str::Ulid;
use laravel::time::Dates;
use serde::{Deserialize, Serialize};

use crate::ai::artifacts::SelectQuery;
use crate::ai::tools::english::message;
use crate::ai::tools::files::WORKSPACE_DIRECTORY;
use crate::ai::tools::{guards, statement};
use crate::cloning::connection::Database;
use crate::cloning::dependency_order;
use crate::cloning::schema::{DatabaseSchema, Family, TableSchema};
use crate::models::{ConnectionSettings, Driver};

/// The folder of the workspace of the user holding the exports.
pub const EXPORTS_DIRECTORY: &str = "exports";

/// Keeps the archives out of the Git repository of the project.
const IGNORE_FILE: &str = ".gitignore";
const IGNORE_CONTENT: &str = "# The exports of opendb are never versioned.\n*\n";

/// The rows read at once from a query, and the most rows of one INSERT of a dump.
const CHUNK_ROWS: usize = 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    #[default]
    Sql,
    Csv,
}

impl ExportFormat {
    pub const ALL: [Self; 2] = [Self::Sql, Self::Csv];

    pub fn name(self) -> &'static str {
        match self {
            Self::Sql => "sql",
            Self::Csv => "csv",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.name() == name)
    }
}

/// How the files of an export are compressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "lowercase")]
pub enum Compression {
    #[default]
    Zip,
    Tar,
    /// A single file compressed as it is (`.sql.gz`), several files in a `.tar.gz`.
    Gzip,
    /// The file as it is when the export makes only one, a zip archive otherwise.
    None,
}

impl Compression {
    pub const ALL: [Self; 4] = [Self::Zip, Self::Tar, Self::Gzip, Self::None];

    pub fn name(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::Tar => "tar",
            Self::Gzip => "gzip",
            Self::None => "none",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|compression| compression.name() == name)
    }
}

/// What is exported of a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parts {
    pub schema: bool,
    pub data: bool,
}

impl Parts {
    pub const ALL: Self = Self {
        schema: true,
        data: true,
    };
}

/// A table to export, with what is exported of it.
pub struct Selected<'a> {
    pub table: &'a TableSchema,
    pub parts: Parts,
}

/// The tables to export, in the order of their foreign keys: those asked for, or every table the agent may see with its
/// schema and its data when none is.
pub fn select<'a>(
    schema: &'a DatabaseSchema,
    asked: &[(String, Parts)],
    hidden_tables: &[String],
) -> Result<Vec<Selected<'a>>, ExportError> {
    for (name, _) in asked {
        guards::assert_table_allowed(name, hidden_tables).map_err(ExportError::Text)?;
    }

    let unknown: Vec<&str> = asked
        .iter()
        .filter(|(name, _)| schema.table(name).is_none())
        .map(|(name, _)| name.as_str())
        .collect();

    if !unknown.is_empty() {
        return Err(ExportError::message(
            "exports.errors.unknown_tables",
            &[("tables", unknown.join(", "))],
        ));
    }

    let parts: HashMap<&str, Parts> = asked.iter().map(|(name, parts)| (name.as_str(), *parts)).collect();
    let tables: Vec<&TableSchema> = schema
        .tables
        .iter()
        .filter(|table| match asked.is_empty() {
            true => guards::assert_table_allowed(&table.name, hidden_tables).is_ok(),
            false => parts.contains_key(table.name.as_str()),
        })
        .collect();
    let selected: Vec<Selected> = dependency_order(tables)
        .into_iter()
        .map(|table| Selected {
            table,
            parts: parts.get(table.name.as_str()).copied().unwrap_or(Parts::ALL),
        })
        .collect();

    if !selected.iter().any(|table| table.parts.schema || table.parts.data) {
        return Err(ExportError::message("exports.errors.nothing_selected", &[]));
    }

    Ok(selected)
}

/// The exports folder of a user in a working folder.
#[derive(Clone, Debug)]
pub struct Destination {
    root: PathBuf,
    directory: PathBuf,
    /// The folder relative to the working folder, as the agent and the page name its files.
    relative: String,
}

impl Destination {
    pub fn of(root: &str, user_id: u64) -> Self {
        let relative = format!("{WORKSPACE_DIRECTORY}/users/{user_id}/{EXPORTS_DIRECTORY}");

        Self {
            root: PathBuf::from(root),
            directory: Path::new(root).join(&relative),
            relative,
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The folder relative to the working folder of the project.
    pub fn relative(&self) -> &str {
        &self.relative
    }

    /// The file at this path of the working folder, if it is one of the folder, links resolved.
    pub fn locate(&self, path: &str) -> Option<PathBuf> {
        let directory = self.directory.canonicalize().ok()?;
        let file = self
            .root
            .join(path.trim_start_matches(['/', '\\']))
            .canonicalize()
            .ok()?;

        (file.starts_with(&directory) && file != directory && file.is_file()).then_some(file)
    }

    /// The archive of the folder with this name, none for a name that would lead out of it.
    pub fn file(&self, name: &str) -> Option<PathBuf> {
        let name = Path::new(name).file_name()?;

        Some(self.directory.join(name))
    }
}

/// The archive an export wrote.
#[derive(Debug)]
pub struct Exported {
    /// Its path relative to the working folder.
    pub path: String,
    pub bytes: u64,
    pub modified_at: String,
}

/// Why an export failed: told to the agent in English, translated on the page.
#[derive(Debug)]
pub enum ExportError {
    Database(sqlx::Error),
    /// A file of the export that couldn't be written.
    File(PathBuf),
    /// A message of opendb, by its key.
    Message {
        key: &'static str,
        params: Vec<(&'static str, String)>,
    },
    /// What a guard or the system said, as it said it.
    Text(String),
}

/// A message key and its named parameters.
type KeyedMessage = (&'static str, Vec<(&'static str, String)>);

impl From<sqlx::Error> for ExportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl ExportError {
    pub(crate) fn message(key: &'static str, params: &[(&'static str, String)]) -> Self {
        Self::Message {
            key,
            params: params.to_vec(),
        }
    }

    /// The key of the message and its parameters, or the text that has none.
    fn parts(&self) -> Result<KeyedMessage, String> {
        match self {
            Self::Database(error) => Err(statement::error_message(error)),
            Self::File(path) => Ok(("exports.errors.write", vec![("path", path.display().to_string())])),
            Self::Message { key, params } => Ok((key, params.clone())),
            Self::Text(text) => Err(text.clone()),
        }
    }

    pub fn english(&self) -> String {
        match self.parts() {
            Ok((key, params)) => {
                let params: Vec<(&str, &str)> = params.iter().map(|(name, value)| (*name, value.as_str())).collect();

                message(key, &params)
            }
            Err(text) => text,
        }
    }

    /// The JSON `{key, params}` the page translates, or the text that has no translation.
    pub fn translatable(&self) -> String {
        match self.parts() {
            Ok((key, params)) => {
                let params: serde_json::Map<String, serde_json::Value> = params
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), serde_json::Value::String(value)))
                    .collect();

                serde_json::json!({ "key": key, "params": params }).to_string()
            }
            Err(text) => text,
        }
    }
}

/// Export the tables into an archive of the destination. The rows are read on a connection of their own, in a read-only
/// transaction that sees the database as it is when the export starts, its dates in UTC.
pub async fn export_tables(
    database: &mut Database,
    schema: &DatabaseSchema,
    selected: &[Selected<'_>],
    format: ExportFormat,
    compression: Compression,
    destination: &Destination,
    database_name: &str,
) -> Result<Exported, ExportError> {
    let moment = laravel::now();
    let base_name = format!("{database_name}_{}", moment.format("%Y%m%d_%H%M%S"));
    let header = format!(
        "-- Dump generated by opendb for {}\n-- Source: {database_name} | Date: {}\n\n",
        database.driver().name(),
        moment.format("%Y-%m-%d %H:%M:%S"),
    );

    in_working_directory(destination, &base_name, compression, async |directory| {
        begin_snapshot(database).await?;

        let written = match format {
            ExportFormat::Sql => {
                let path = directory.join(format!("{base_name}.sql"));

                sql::write(database, schema, selected, &path, &header, true)
                    .await
                    .map(|()| vec![path])
            }
            ExportFormat::Csv => csv::write_tables(database, schema, selected, directory, &header).await,
        };

        let _ = database.execute("rollback").await;

        written
    })
    .await
}

/// Export the rows of the query as a CSV file, archived in the destination, with the number of rows exported. A query
/// that gives no row exports nothing.
pub async fn export_query(
    database: &mut Database,
    query: &SelectQuery,
    compression: Compression,
    destination: &Destination,
    database_name: &str,
) -> Result<(Exported, u64), ExportError> {
    let base_name = format!("{database_name}_{}", laravel::now().format("%Y%m%d_%H%M%S"));
    let mut rows = 0;
    let exported = in_working_directory(destination, &base_name, compression, async |directory| {
        let path = directory.join(format!("{base_name}.csv"));

        rows = csv::write_query(database, query, &path).await?;

        match rows {
            0 => Err(ExportError::message("exports.errors.empty_query", &[])),
            _ => Ok(vec![path]),
        }
    })
    .await?;

    Ok((exported, rows))
}

/// Write the files of an export in a folder of their own, archive them in the destination, then delete the folder.
async fn in_working_directory(
    destination: &Destination,
    base_name: &str,
    compression: Compression,
    write: impl AsyncFnOnce(&Path) -> Result<Vec<PathBuf>, ExportError>,
) -> Result<Exported, ExportError> {
    let directory = std::env::temp_dir().join(format!("opendb-export-{}", Ulid::new()));

    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(|_| ExportError::File(directory.clone()))?;

    let archived = match write(&directory).await {
        Ok(files) => {
            let target = destination.directory.clone();
            let base_name = base_name.to_owned();

            tokio::task::spawn_blocking(move || archive::archive(&files, &target, &base_name, compression))
                .await
                .map_err(|error| ExportError::Text(error.to_string()))
                .and_then(|archived| archived)
        }
        Err(failure) => Err(failure),
    };

    let _ = tokio::fs::remove_dir_all(&directory).await;
    let path = archived?;

    ignore_in_version_control(&destination.directory).await;

    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|_| ExportError::File(path.clone()))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();

    Ok(Exported {
        path: format!("{}/{name}", destination.relative),
        bytes: metadata.len(),
        modified_at: laravel::now().format("%Y-%m-%dT%H:%M:%S%:z"),
    })
}

/// Written once an archive exists in the folder, so that a failed export leaves no folder behind.
async fn ignore_in_version_control(directory: &Path) {
    let path = directory.join(IGNORE_FILE);

    if !tokio::fs::try_exists(&path).await.unwrap_or(true) {
        let _ = tokio::fs::write(&path, IGNORE_CONTENT).await;
    }
}

/// The session of the export: dates in UTC, and a read-only transaction whose reads all see the same state.
async fn begin_snapshot(database: &mut Database) -> Result<(), ExportError> {
    let statements: &[&str] = match database.family() {
        Family::Mysql => &[
            "set time_zone = '+00:00'",
            "start transaction with consistent snapshot, read only",
        ],
        Family::Postgres => &[
            "set time zone 'UTC'",
            "set datestyle = 'ISO, YMD'",
            "begin transaction isolation level repeatable read read only",
        ],
        Family::Sqlite => &["begin"],
    };

    for statement in statements {
        database.execute(statement).await?;
    }

    Ok(())
}

/// The name of the database in the names of its archives: the name of its file for SQLite.
pub fn database_name(settings: &ConnectionSettings) -> String {
    let name = match settings.driver {
        Driver::Sqlite => Path::new(&settings.database)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default(),
        _ => settings.database.clone(),
    };

    file_safe(&name, "export")
}

/// The name with every run of characters other than letters, digits, `_`, `.` and `-` replaced by `_`, without a `.`
/// or `_` at its ends: the fallback when nothing is left.
fn file_safe(name: &str, fallback: &str) -> String {
    let mut safe = String::with_capacity(name.len());

    for character in name.chars() {
        match character.is_alphanumeric() || matches!(character, '_' | '.' | '-') {
            true => safe.push(character),
            false if !safe.ends_with('_') => safe.push('_'),
            false => {}
        }
    }

    let safe = safe.trim_matches(['.', '_']);

    match safe.is_empty() {
        true => fallback.to_owned(),
        false => safe.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_in_a_file_name() {
        assert_eq!(file_safe("shop", "export"), "shop");
        assert_eq!(file_safe("my shop/2024", "export"), "my_shop_2024");
        assert_eq!(file_safe("..", "export"), "export");
        assert_eq!(file_safe("été  ", "export"), "été");
    }

    #[test]
    fn a_file_of_the_destination_stays_in_it() {
        let destination = Destination::of("/work", 3);

        assert_eq!(
            destination.file("../../secret.zip"),
            Some(PathBuf::from("/work/.opendb/users/3/exports/secret.zip"))
        );
        assert_eq!(destination.file(".."), None);
    }
}
