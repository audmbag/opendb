//! The designer of the tables: create a table, change its structure, move one of its columns, rename it, empty it,
//! copy it or drop it. The statements are written by the schema builder of Laravel Rust for the engine of the project,
//! as opendb wrote them with the one of Laravel.

pub mod agent_input;
pub mod assistant;
pub mod builder;
pub mod catalog;
pub mod operations;
pub mod positioner;
pub mod reader;
pub mod recorder;
pub mod runner;
pub mod sqlite_definition;
pub mod validator;

use laravel::db::{AnyConnection, Driver as Engine};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::privileges::Privilege;
use crate::tables::{Browser, TableError};

/// How the default of a column is given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultKind {
    #[default]
    None,
    Value,
    Current,
    Expression,
}

/// A column of the designer. `original` is its name in the database, none for a new column; `changed` tells that its
/// definition must be written again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnDesign {
    pub original: Option<String>,
    #[serde(default)]
    pub changed: bool,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub length: Option<u32>,
    #[serde(default)]
    pub precision: Option<u8>,
    #[serde(default)]
    pub scale: Option<u8>,
    #[serde(default)]
    pub unsigned: bool,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub default_kind: DefaultKind,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub auto_increment: bool,
    #[serde(default)]
    pub options: Vec<String>,
    /// The type as the database declares it, shown for a type the designer does not offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexDesign {
    pub original: Option<String>,
    pub name: Option<String>,
    pub columns: Vec<String>,
    #[serde(default)]
    pub unique: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignKeyDesign {
    pub original: Option<String>,
    pub name: Option<String>,
    pub columns: Vec<String>,
    pub references_table: String,
    pub references_columns: Vec<String>,
    #[serde(default)]
    pub on_delete: Option<String>,
    #[serde(default)]
    pub on_update: Option<String>,
}

/// A table as the designer edits it. Each element keeps the name it has in the database, so that the changes of the
/// user can be told apart from what stays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableDesign {
    pub name: String,
    pub columns: Vec<ColumnDesign>,
    #[serde(default)]
    pub primary_key: Vec<String>,
    /// The name the database gives the primary key, read from it: PostgreSQL may have named it otherwise than its
    /// grammar does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_key_name: Option<String>,
    #[serde(default)]
    pub indexes: Vec<IndexDesign>,
    #[serde(default)]
    pub foreign_keys: Vec<ForeignKeyDesign>,
}

impl TableDesign {
    pub fn column(&self, name: &str) -> Option<&ColumnDesign> {
        self.columns.iter().find(|column| column.name == name)
    }

    /// Whether the primary key is the auto-incremented column alone, which declares it itself.
    pub fn primary_key_is_auto_increment(&self) -> bool {
        self.columns
            .iter()
            .find(|column| column.auto_increment)
            .is_some_and(|column| self.primary_key == [column.name.clone()])
    }
}

/// Why the designer did nothing.
#[derive(Debug)]
pub enum DesignError {
    /// The values refused, by field, each message a key of lang/ or a JSON `{key, params}`.
    Invalid(Vec<(String, String)>),
    /// A statement the database refused, with what it said, or a change the engine cannot make (no statement).
    Failed {
        statement: String,
        message: String,
    },
    Table(TableError),
}

impl From<TableError> for DesignError {
    fn from(error: TableError) -> Self {
        Self::Table(error)
    }
}

impl DesignError {
    /// A change refused before any statement, its message a key of lang/ with its parameters.
    pub fn refused(key: &str, params: Value) -> Self {
        Self::Failed {
            statement: String::new(),
            message: json!({ "key": key, "params": params }).to_string(),
        }
    }

    /// The error of a statement that failed, with the reason the database gave.
    pub fn of_statement(statement: impl Into<String>, error: &laravel::Error) -> Self {
        Self::Failed {
            statement: statement.into(),
            message: runner::reason(error),
        }
    }
}

/// The engine the statements are written for, which tells MariaDB from MySQL.
pub fn is_mysql(connection: &AnyConnection) -> bool {
    matches!(connection.driver(), Engine::MySql | Engine::MariaDb)
}

/// The structure of the table, as the designer edits it.
///
/// # Errors
///
/// When the table is out of reach or missing, or the database does not answer.
pub async fn design(browser: &Browser, connection: &AnyConnection, table: &str) -> Result<TableDesign, DesignError> {
    browser.require(Privilege::Select, Some(table))?;
    require_table(browser, table)?;

    reader::read(connection, table).await
}

/// The statements that would give the table the design, or create it when `table` is none. Where the engine changes
/// its structure in a transaction, they run in one that is always undone.
///
/// # Errors
///
/// When the design breaks a rule, the table is out of reach, or the database refuses a statement.
pub async fn preview(
    browser: &Browser,
    connection: &AnyConnection,
    table: Option<&str>,
    input: &Value,
) -> Result<Vec<String>, DesignError> {
    let phases = prepare(browser, connection, table, input).await?;

    runner::preview(connection, phases).await
}

/// Give the table the design, or create it when `table` is none, and give the statements that ran.
///
/// # Errors
///
/// When the design breaks a rule, the table is out of reach, or the database refuses a statement.
pub async fn apply(
    browser: &Browser,
    connection: &AnyConnection,
    table: Option<&str>,
    input: &Value,
) -> Result<Vec<String>, DesignError> {
    let phases = prepare(browser, connection, table, input).await?;

    runner::apply(connection, phases).await
}

/// The design checked against the rules, and the phases giving it to the table. Creating a table needs CREATE on the
/// project, changing one ALTER on it.
async fn prepare(
    browser: &Browser,
    connection: &AnyConnection,
    table: Option<&str>,
    input: &Value,
) -> Result<Vec<builder::Phase>, DesignError> {
    match table {
        None => browser.require(Privilege::Create, None)?,
        Some(table) => {
            browser.require(Privilege::Alter, Some(table))?;
            require_table(browser, table)?;
        }
    }

    let design = validator::validate(input, table).map_err(DesignError::Invalid)?;

    match table {
        None => Ok(builder::create(&design)),
        Some(table) => {
            let current = reader::read(connection, table).await?;

            builder::alter(connection, &current, &design).await
        }
    }
}

/// The statements that would move the column after another one, or first when `after` is none.
///
/// # Errors
///
/// When the table is out of reach, the engine cannot move a column, or the database refuses a statement.
pub async fn preview_column_move(
    browser: &Browser,
    connection: &AnyConnection,
    table: &str,
    column: &str,
    after: Option<&str>,
) -> Result<Vec<String>, DesignError> {
    browser.require(Privilege::Alter, Some(table))?;
    require_table(browser, table)?;

    positioner::preview_move(connection, table, column, after).await
}

/// Move the column after another one, or first when `after` is none, and give the statements that ran.
///
/// # Errors
///
/// When the table is out of reach, the engine cannot move a column, or the database refuses a statement.
pub async fn move_column(
    browser: &Browser,
    connection: &AnyConnection,
    table: &str,
    column: &str,
    after: Option<&str>,
) -> Result<Vec<String>, DesignError> {
    browser.require(Privilege::Alter, Some(table))?;
    require_table(browser, table)?;

    positioner::move_column(connection, table, column, after).await
}

/// Refuse a table the user cannot see or that does not exist.
fn require_table(browser: &Browser, table: &str) -> Result<(), TableError> {
    if browser.is_out_of_reach(table) {
        return Err(TableError::NotFound);
    }

    browser.table(table).map(|_| ())
}
