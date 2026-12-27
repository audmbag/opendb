//! The Tables page: the tables of a project's database, the rows of one of them one page at a time, its structure, its
//! definition and the relations of a row. Nothing written by the user reaches the SQL as is: columns are checked against
//! the schema, operators and directions come from closed lists, and values are bound.

pub mod assistant;
pub mod changes;
pub mod definition;
pub mod query;
pub mod record_form;
pub mod rows;
pub mod structure;
pub mod view;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::container::singleton;
use laravel::db::sqlx;

use crate::ai::tools::guards::cites;
use crate::cloning::connection::Database;
use crate::cloning::schema::{DatabaseSchema, TableSchema};
use crate::models::{ConnectionError, ConnectionLocation, DriverConfig, User};
use crate::privileges::guard::{self, Denial};
use crate::privileges::{Privilege, TableAccess};
use crate::ssh::Tunnels;

/// How long a schema read for a project is trusted, before the next request reads it again. Opening a page reads it
/// again too, when [`is_read_on_opening`].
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
    /// The privileges of the user refuse the operation or the query.
    #[error("{0}")]
    Denied(#[from] Denial),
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

    /// Forget the schema of the project's database, which the next request then reads again.
    pub fn forget(&self, config: &DriverConfig) {
        self.cached
            .lock()
            .expect("the schemas are never poisoned")
            .remove(&schema_key(config));
    }
}

/// Whether a page that opens reads the schema again, to show what changed outside opendb. On another server, its queries
/// one after the other take seconds: the page opens with the schema kept, which connecting again forgets.
pub fn is_read_on_opening(config: &DriverConfig) -> bool {
    config.connection_location() == ConnectionLocation::Local
}

/// The key a schema is kept under: it names the connection too, so that a project moved to another database never shows
/// the former one's tables.
fn schema_key(config: &DriverConfig) -> String {
    format!("{}|{}", config.project_id, config.settings().connection_string())
}

/// An open connection to a project's database, with its schema, as a user reaches it: the tables they hold no privilege
/// on are out of their sight, and their queries are checked against their privileges.
pub struct Browser {
    pub database: Database,
    pub schema: Arc<DatabaseSchema>,
    pub access: TableAccess,
    /// The name that may qualify a table of the project in a query, like the name of its database.
    database_name: String,
    /// The tables the user holds no privilege on.
    out_of_reach: Vec<String>,
}

impl Browser {
    /// Reach the project's database for opendb itself, through its SSH tunnel when it has one. `fresh` reads the schema
    /// again.
    pub async fn open(
        config: &DriverConfig,
        tunnels: &Tunnels,
        schemas: &Schemas,
        fresh: bool,
    ) -> Result<Self, TableError> {
        Self::open_as(config, TableAccess::unrestricted(), tunnels, schemas, fresh).await
    }

    /// Reach the project's database for the user, whose privileges on the project decide what they see and run.
    pub async fn open_for(
        config: &DriverConfig,
        user: &User,
        tunnels: &Tunnels,
        schemas: &Schemas,
        fresh: bool,
    ) -> Result<Self, TableError> {
        let access = TableAccess::of(user, &config.project_id.to_string())
            .await
            .map_err(|error| TableError::Query(error.to_string()))?;

        Self::open_as(config, access, tunnels, schemas, fresh).await
    }

    /// Reach the project's database with these privileges, which decide what is seen and run.
    pub async fn open_as(
        config: &DriverConfig,
        access: TableAccess,
        tunnels: &Tunnels,
        schemas: &Schemas,
        fresh: bool,
    ) -> Result<Self, TableError> {
        let settings = config.settings();
        let mut database = Database::open(&settings, tunnels, false).await?;

        match schemas.get(schema_key(config), &mut database, fresh).await {
            Ok(schema) => {
                let mut browser = Self {
                    database,
                    schema,
                    access,
                    database_name: settings.database.clone(),
                    out_of_reach: Vec::new(),
                };

                browser.find_out_of_reach();

                Ok(browser)
            }
            Err(error) => {
                database.close().await;

                Err(error)
            }
        }
    }

    /// Read the schema again, after the structure of the database changed: the pages reading it later see it too.
    pub async fn refresh(&mut self, config: &DriverConfig, schemas: &Schemas) -> Result<(), TableError> {
        self.schema = schemas.get(schema_key(config), &mut self.database, true).await?;
        self.find_out_of_reach();

        Ok(())
    }

    pub fn table(&self, name: &str) -> Result<&TableSchema, TableError> {
        self.schema.table(name).ok_or(TableError::NotFound)
    }

    /// The tables the user holds a privilege on.
    pub fn visible_tables(&self) -> impl Iterator<Item = &TableSchema> {
        self.schema
            .tables
            .iter()
            .filter(|table| !self.is_out_of_reach(&table.name))
    }

    /// The schema without the tables the user holds no privilege on, for the pages to complete only the others.
    pub fn visible_schema(&self) -> Arc<DatabaseSchema> {
        if self.out_of_reach.is_empty() {
            return Arc::clone(&self.schema);
        }

        let mut schema = (*self.schema).clone();

        schema.tables.retain(|table| !self.is_out_of_reach(&table.name));

        Arc::new(schema)
    }

    /// Whether the user holds no privilege on the table.
    pub fn is_out_of_reach(&self, table: &str) -> bool {
        self.out_of_reach
            .iter()
            .any(|hidden| hidden.eq_ignore_ascii_case(table))
    }

    /// The tables the user holds no privilege on, which stay out of their sight like the tables hidden from the agent.
    pub fn out_of_reach(&self) -> &[String] {
        &self.out_of_reach
    }

    /// Refuse an operation without the privilege on the table, or on the whole project without a table.
    pub fn require(&self, privilege: Privilege, table: Option<&str>) -> Result<(), TableError> {
        Ok(self.access.require(privilege, table)?)
    }

    /// Refuse a query the privileges of the user do not allow.
    pub fn assert_query_allowed(&self, sql: &str) -> Result<(), Denial> {
        if self.access.privileges.unrestricted {
            return Ok(());
        }

        let known: Vec<String> = self.schema.tables.iter().map(|table| table.name.clone()).collect();
        let schema_name = Path::new(&self.database_name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&self.database_name);

        guard::assert_allowed(sql, &self.access, &known, &[&self.database_name, schema_name])
    }

    /// Refuse a privilege that is not about the statement itself, like EXPORT for the rows a query reads: it is needed
    /// on every table the query cites, or on the whole project when it cites none.
    pub fn require_on_query(&self, privilege: Privilege, sql: &str) -> Result<(), TableError> {
        if self.access.privileges.allows_on_project(privilege) {
            return Ok(());
        }

        let cited: Vec<&str> = self
            .schema
            .tables
            .iter()
            .map(|table| table.name.as_str())
            .filter(|table| cites(sql, table))
            .collect();

        if cited.is_empty() {
            return self.require(privilege, None);
        }

        cited
            .into_iter()
            .try_for_each(|table| self.require(privilege, Some(table)))
    }

    fn find_out_of_reach(&mut self) {
        self.out_of_reach = self
            .access
            .privileges
            .hidden_among(self.schema.tables.iter().map(|table| table.name.as_str()));
    }

    pub async fn close(self) {
        self.database.close().await;
    }
}
