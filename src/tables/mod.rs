//! The Tables page: the tables of a project's database, the rows of one of them one page at a time, its structure, its
//! definition and the relations of a row. Nothing written by the user reaches the SQL as is: columns are checked against
//! the schema, operators and directions come from closed lists, and values are bound.

pub mod changes;
pub mod definition;
pub mod query;
pub mod record_form;
pub mod rows;
pub mod structure;
pub mod view;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::container::singleton;
use laravel::db::sqlx;

use crate::cloning::connection::Database;
use crate::cloning::schema::{DatabaseSchema, TableSchema};
use crate::models::{ConnectionError, DriverConfig};
use crate::ssh::Tunnels;

/// How long a schema read for a project is trusted, before the next request reads it again. Opening the page always
/// reads it again.
const SCHEMA_LIFETIME: Duration = Duration::from_secs(300);

/// Why the Tables page could not answer.
#[derive(Debug, thiserror::Error)]
pub enum TableError {
    #[error("tables.errors.table_not_found")]
    NotFound,
    #[error("{0}")]
    Connection(#[from] ConnectionError),
    #[error("tables.errors.unknown_column")]
    UnknownColumn { column: String, table: String },
    /// The key of a row names no column of its table, or none at all.
    #[error("database.records.invalid_key")]
    InvalidKey { table: String, columns: String },
    #[error("database.records.not_found")]
    RecordNotFound { table: String, key: String },
    /// The reason the database gave, shown as is.
    #[error("{0}")]
    Query(String),
}

impl From<sqlx::Error> for TableError {
    fn from(error: sqlx::Error) -> Self {
        Self::Query(match &error {
            sqlx::Error::Database(database) => database.message().to_owned(),
            _ => error.to_string(),
        })
    }
}

/// The schemas read from the projects' databases, kept a while so that each page of rows doesn't read the schema again.
pub struct Schemas {
    cached: Arc<Mutex<HashMap<String, CachedSchema>>>,
}

struct CachedSchema {
    read_at: Instant,
    schema: Arc<DatabaseSchema>,
}

#[singleton]
async fn schemas() -> laravel::Result<Schemas> {
    Ok(Schemas { cached: Arc::default() })
}

impl Schemas {
    /// The schema of the database, read again when asked or when the one kept is too old. The key names the
    /// connection too, so that a project moved to another database never shows the former one's tables.
    async fn get(&self, key: String, database: &mut Database, fresh: bool) -> Result<Arc<DatabaseSchema>, TableError> {
        if !fresh {
            let cached = self.cached.lock().expect("the schemas are never poisoned");

            if let Some(kept) = cached.get(&key).filter(|kept| kept.read_at.elapsed() < SCHEMA_LIFETIME) {
                return Ok(kept.schema.clone());
            }
        }

        let schema = Arc::new(DatabaseSchema::read(database).await?);

        self.cached.lock().expect("the schemas are never poisoned").insert(
            key,
            CachedSchema {
                read_at: Instant::now(),
                schema: schema.clone(),
            },
        );

        Ok(schema)
    }
}

/// The key a schema is kept under: it names the connection too, so that a project moved to another database never shows
/// the former one's tables.
fn schema_key(config: &DriverConfig) -> String {
    format!("{}|{}", config.project_id, config.settings().connection_string())
}

/// An open connection to a project's database, with its schema.
pub struct Browser {
    pub database: Database,
    pub schema: Arc<DatabaseSchema>,
}

impl Browser {
    /// Reach the project's database, through its SSH tunnel when it has one. `fresh` reads the schema again.
    pub async fn open(
        config: &DriverConfig,
        tunnels: &Tunnels,
        schemas: &Schemas,
        fresh: bool,
    ) -> Result<Self, TableError> {
        let settings = config.settings();
        let mut database = Database::open(&settings, tunnels, false).await?;

        match schemas.get(schema_key(config), &mut database, fresh).await {
            Ok(schema) => Ok(Self { database, schema }),
            Err(error) => {
                database.close().await;

                Err(error)
            }
        }
    }

    /// Read the schema again, after the structure of the database changed: the pages reading it later see it too.
    pub async fn refresh(&mut self, config: &DriverConfig, schemas: &Schemas) -> Result<(), TableError> {
        self.schema = schemas.get(schema_key(config), &mut self.database, true).await?;

        Ok(())
    }

    pub fn table(&self, name: &str) -> Result<&TableSchema, TableError> {
        self.schema.table(name).ok_or(TableError::NotFound)
    }

    pub async fn close(self) {
        self.database.close().await;
    }
}
