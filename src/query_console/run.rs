//! The statements typed in a console, run one after the other until one fails, in the transaction the user chose. A
//! statement that gives rows gives its first ones, as a list of values per row so that two columns of the same name
//! both show; any other gives the number of rows it changed.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Instant;

use laravel::db::sqlx::postgres::{PgRow, PgValueFormat};
use laravel::db::sqlx::{self, Column, Either, Row, TypeInfo, ValueRef};
use laravel::stream::TryStreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::ai::artifacts::write_impact;
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::{guards, statement};
use crate::cloning::connection::Database;
use crate::cloning::copy::Value;
use crate::models::Driver;
use crate::query_console::{admin, splitter};
use crate::tables::Browser;
use crate::tables::rows::json_value;

/// The rows a statement shows at most; the editor reads the next ones page by page.
pub const ROW_LIMIT: usize = 1000;

/// The statements after which the schema kept for the project no longer describes the database.
static SCHEMA_CHANGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:CREATE|ALTER|DROP|RENAME|TRUNCATE)\b").expect("the pattern is valid"));

/// The statements that may give rows, whose columns are read from the database when they give none.
static GIVES_ROWS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[\s(]*(?:SELECT|WITH|VALUES|TABLE|SHOW|EXPLAIN|DESCRIBE|DESC|PRAGMA|CALL)\b|\bRETURNING\b")
        .expect("the pattern is valid")
});

/// The statements that MySQL commits at once, whatever the transaction.
static COMMITS_AT_ONCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:CREATE|ALTER|DROP|RENAME|TRUNCATE|GRANT|REVOKE|LOCK|UNLOCK)\b")
        .expect("the pattern is valid")
});

/// How the statements of a run are kept.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransactionMode {
    /// Each statement is kept as soon as it runs, as in any SQL client.
    #[default]
    Auto,
    /// The statements are kept together at the end, and all undone when one of them fails.
    Atomic,
    /// The statements run, show their results, then are all undone.
    DryRun,
}

/// The values of the `:name` parameters, by name without the colon; none for NULL.
pub type Bindings = HashMap<String, Option<String>>;

/// How a script runs: the values of its parameters, its transaction, and whether it may only read.
#[derive(Debug, Default)]
pub struct RunOptions {
    pub bindings: Bindings,
    pub mode: TransactionMode,
    /// Only statements that read may run, and nothing they do is kept.
    pub read_only: bool,
}

/// What a statement gave.
#[derive(Debug, Serialize)]
pub struct StatementResult {
    pub statement: String,
    /// None for a statement that gives no rows.
    pub columns: Option<Vec<String>>,
    pub rows: Vec<Vec<Json>>,
    /// Whether the statement gave more rows than those shown.
    pub truncated: bool,
    /// The rows the statement changed, for a statement that gives no rows.
    pub affected: Option<u64>,
    /// How long it ran, in milliseconds.
    pub duration: u64,
}

/// The statement the database refused, numbered from 1, with its reason.
#[derive(Debug, Serialize)]
pub struct StatementFailure {
    pub index: usize,
    pub statement: String,
    /// The words of the database, or a `{key, params}` of opendb the page translates.
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct ConsoleRun {
    pub results: Vec<StatementResult>,
    pub error: Option<StatementFailure>,
    /// `committed` or `rolled_back` at the end of a transaction, none in auto-commit.
    pub transaction: Option<&'static str>,
    /// Whether a statement may have changed the structure of the database, which was kept.
    #[serde(skip)]
    pub schema_changed: bool,
}

/// Why nothing ran.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("tables.console.errors.empty")]
    Empty,
    #[error("tables.console.errors.cannot_roll_back")]
    CannotRollBack,
    #[error("{0}")]
    Database(String),
}

impl From<sqlx::Error> for RunError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(statement::error_message(&error))
    }
}

/// Run the statements of the script, one after the other until one fails. Every statement is checked before the first
/// runs, so a statement the user may not run stops the script before anything changed.
///
/// # Errors
///
/// When there is nothing to run, or when the transaction would not undo what the mode undoes.
pub async fn run(browser: &mut Browser, sql: &str, options: &RunOptions, limit: usize) -> Result<ConsoleRun, RunError> {
    let statements = splitter::split(sql, browser.database.family());

    if statements.is_empty() {
        return Err(RunError::Empty);
    }

    if let Some(failure) = first_refusal(browser, &statements, options) {
        return Ok(ConsoleRun {
            results: Vec::new(),
            error: Some(failure),
            transaction: None,
            schema_changed: false,
        });
    }

    // Read-only, nothing is kept either: the guard is not the only protection.
    let mode = if options.read_only {
        TransactionMode::DryRun
    } else {
        options.mode
    };
    let in_transaction = mode != TransactionMode::Auto;

    if in_transaction && !can_roll_back(browser, &statements).await? {
        return Err(RunError::CannotRollBack);
    }

    if in_transaction {
        browser.database.execute(begin(browser.database.driver())).await?;
    }

    let mut results = Vec::with_capacity(statements.len());
    let mut error = None;
    let mut schema_changed = false;

    for (index, text) in statements.iter().enumerate() {
        let ran = match check_statement(browser, text, options) {
            Ok(query) => execute(&mut browser.database, text, &query, limit)
                .await
                .map_err(|error| statement::error_message(&error)),
            Err(message) => Err(message),
        };

        match ran {
            Ok(result) => {
                schema_changed = schema_changed || SCHEMA_CHANGE.is_match(text);
                results.push(result);
            }
            Err(message) => {
                error = Some(StatementFailure {
                    index: index + 1,
                    statement: text.clone(),
                    message,
                });
                break;
            }
        }
    }

    let transaction = if in_transaction {
        let commit = mode == TransactionMode::Atomic && error.is_none();
        let ended = browser
            .database
            .execute(if commit { "COMMIT" } else { "ROLLBACK" })
            .await;

        Some(if commit && ended.is_ok() {
            "committed"
        } else {
            "rolled_back"
        })
    } else {
        None
    };

    Ok(ConsoleRun {
        results,
        error,
        transaction,
        // Undone, the statements left the structure of the database as it was.
        schema_changed: schema_changed && transaction != Some("rolled_back"),
    })
}

/// The first statement of the script the user may not run, without running any: the console asks it before having
/// a statement that may lose data confirmed, so as not to have confirmed a statement that is then refused.
///
/// # Errors
///
/// When there is nothing to run.
pub fn check(browser: &Browser, sql: &str, options: &RunOptions) -> Result<Option<StatementFailure>, RunError> {
    let statements = splitter::split(sql, browser.database.family());

    if statements.is_empty() {
        return Err(RunError::Empty);
    }

    Ok(first_refusal(browser, &statements, options))
}

fn first_refusal(browser: &Browser, statements: &[String], options: &RunOptions) -> Option<StatementFailure> {
    statements.iter().enumerate().find_map(|(index, text)| {
        check_statement(browser, text, options)
            .err()
            .map(|message| StatementFailure {
                index: index + 1,
                statement: text.clone(),
                message,
            })
    })
}

fn begin(driver: Driver) -> &'static str {
    match driver {
        Driver::Mysql | Driver::Mariadb => "START TRANSACTION",
        Driver::Pgsql | Driver::Sqlite => "BEGIN",
    }
}

/// Whether a transaction undoes the statements. PostgreSQL and SQLite undo everything, the structure included. MySQL
/// commits a change of structure at once, and only undoes the tables of InnoDB, its engine with transactions.
async fn can_roll_back(browser: &mut Browser, statements: &[String]) -> Result<bool, RunError> {
    let driver = browser.database.driver();

    if !matches!(driver, Driver::Mysql | Driver::Mariadb) {
        return Ok(true);
    }

    for text in statements {
        let query = BoundQuery::named(text, &every_parameter(text)).map_err(|_| RunError::CannotRollBack)?;

        if guards::assert_read_only(&query, driver).is_ok() {
            continue;
        }

        if COMMITS_AT_ONCE.is_match(text) {
            return Ok(false);
        }

        let Some(parsed) = guards::statement(&query, driver) else {
            return Ok(false);
        };

        if !write_impact::rolls_back(browser, &parsed)
            .await
            .map_err(|error| RunError::Database(error.for_page()))?
        {
            return Ok(false);
        }
    }

    Ok(true)
}

/// Each parameter of the statement, valued NULL: enough to read what the statement does.
fn every_parameter(text: &str) -> Bindings {
    crate::ai::tools::bindings::parameter_names(text)
        .into_iter()
        .map(|name| (name, None))
        .collect()
}

/// The statement with the values of its parameters, once the guards of the console let it run: the privileges of the
/// user, the commands kept for the administration, its parameters, and read-only. None of them asks the database.
fn check_statement(browser: &Browser, text: &str, options: &RunOptions) -> Result<BoundQuery, String> {
    browser.assert_query_allowed(text).map_err(|denial| denial.message())?;

    if let Some(refusal) = admin::refusal(text) {
        return Err(refusal);
    }

    let query = BoundQuery::named(text, &options.bindings).map_err(|missing| {
        let names: Vec<String> = missing.iter().map(|name| format!(":{name}")).collect();

        json!({ "key": "tables.console.errors.missing_parameters", "params": { "parameters": names.join(", ") } })
            .to_string()
    })?;

    if options.read_only && guards::assert_read_only(&query, browser.database.driver()).is_err() {
        return Err(json!({ "key": "tables.console.errors.read_only" }).to_string());
    }

    Ok(query)
}

/// Run the statement and read its first rows, or the number of rows it changed.
pub async fn execute(
    database: &mut Database,
    text: &str,
    query: &BoundQuery,
    limit: usize,
) -> Result<StatementResult, sqlx::Error> {
    let started = Instant::now();
    let gives_rows = GIVES_ROWS.is_match(text);
    let mut read = read(database, query, limit, gives_rows).await?;

    if read.columns.is_none() && gives_rows {
        read.columns = statement::columns(database, query)
            .await
            .ok()
            .filter(|columns| !columns.is_empty());
    }

    let shows_rows = read.columns.is_some();

    Ok(StatementResult {
        statement: text.to_owned(),
        columns: read.columns,
        rows: read.rows,
        truncated: read.truncated,
        affected: (!shows_rows).then_some(read.affected),
        duration: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// What a statement sent back: its columns once it gave a row, its first rows, and the rows it changed.
#[derive(Default)]
struct Read {
    columns: Option<Vec<String>>,
    rows: Vec<Vec<Json>>,
    truncated: bool,
    affected: u64,
}

/// Read the results of the statement, the rows of its first set only, until the limit.
macro_rules! read_results {
    ($stream:expr, $limit:expr, $value:expr) => {{
        let mut stream = $stream;
        let mut read = Read::default();

        while let Some(item) = stream.try_next().await? {
            match item {
                Either::Left(done) => {
                    read.affected += done.rows_affected();

                    // A procedure of MySQL may give several sets of rows: the first one is shown.
                    if read.columns.is_some() {
                        break;
                    }
                }
                Either::Right(row) => {
                    if read.columns.is_none() {
                        read.columns = Some(row.columns().iter().map(|column| column.name().to_owned()).collect());
                    }

                    if read.rows.len() == $limit {
                        read.truncated = true;
                        break;
                    }

                    let mut values = Vec::with_capacity(row.len());

                    for index in 0..row.len() {
                        values.push($value(&row, index)?);
                    }

                    read.rows.push(values);
                }
            }
        }

        Ok::<Read, sqlx::Error>(read)
    }};
}

/// Bind the values of the parameters as texts, NULL for none: MySQL and SQLite convert them to the types of their
/// columns.
macro_rules! bind_texts {
    ($query:expr, $values:expr) => {{
        let mut query = $query;

        for value in $values {
            query = query.bind(value.as_str().map(str::to_owned));
        }

        query
    }};
}

/// PostgreSQL reads a statement by its simple protocol, which sends every value as text whatever its type, and runs any
/// statement: the parameters are written in as literals PostgreSQL types as it would type a parameter. MySQL and SQLite
/// run a statement without parameters as it is, MySQL preparing neither a procedure nor a trigger, and prepare one with
/// parameters, whose rows are read when it may give some, or else the rows it changed.
async fn read(
    database: &mut Database,
    query: &BoundQuery,
    limit: usize,
    gives_rows: bool,
) -> Result<Read, sqlx::Error> {
    match database {
        Database::Postgres(connection) => {
            let sql = query.sql_with(|position| postgres_literal(&query.values[position - 1]));

            read_results!(
                sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).fetch_many(&mut *connection),
                limit,
                postgres_value
            )
        }
        Database::Mysql { connection, .. } if query.values.is_empty() => read_results!(
            sqlx::raw_sql(sqlx::AssertSqlSafe(query.text().to_owned())).fetch_many(&mut *connection),
            limit,
            statement::mysql_value
        ),
        Database::Mysql { connection, .. } => {
            let sql = sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned()));
            let bound = bind_texts!(sqlx::query(sql), &query.values);

            if gives_rows {
                read_results!(
                    bound
                        .fetch(&mut *connection)
                        .map_ok(Either::<sqlx::mysql::MySqlQueryResult, _>::Right),
                    limit,
                    statement::mysql_value
                )
            } else {
                Ok(Read {
                    affected: bound.execute(&mut *connection).await?.rows_affected(),
                    ..Read::default()
                })
            }
        }
        Database::Sqlite(connection) if query.values.is_empty() => read_results!(
            sqlx::raw_sql(sqlx::AssertSqlSafe(query.text().to_owned())).fetch_many(&mut *connection),
            limit,
            statement::sqlite_value
        ),
        Database::Sqlite(connection) => {
            let sql = sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned()));
            let bound = bind_texts!(sqlx::query(sql), &query.values);

            if gives_rows {
                read_results!(
                    bound
                        .fetch(&mut *connection)
                        .map_ok(Either::<sqlx::sqlite::SqliteQueryResult, _>::Right),
                    limit,
                    statement::sqlite_value
                )
            } else {
                Ok(Read {
                    affected: bound.execute(&mut *connection).await?.rows_affected(),
                    ..Read::default()
                })
            }
        }
    }
}

/// A value written into a statement of PostgreSQL: NULL, or a text between dollar quotes whose tag the text never
/// holds, so that nothing in it ends the literal. Untyped, PostgreSQL gives it the type its place requires, as it does
/// for a parameter.
pub(crate) fn postgres_literal(value: &Json) -> String {
    let Some(text) = value.as_str() else {
        return "NULL".to_owned();
    };
    let mut tag = String::from("$opendb$");
    let mut number = 0;

    // The literal ends at the first tag after the opening one, which must be the closing one.
    while format!("{text}{tag}").find(tag.as_str()) != Some(text.len()) {
        number += 1;
        tag = format!("$opendb{number}$");
    }

    format!("{tag}{text}{tag}")
}

/// A value of PostgreSQL sent as text, as the grid shows it: numbers as numbers, bytes in hexadecimal, everything else
/// as PostgreSQL writes it, exact decimals and JSON included.
pub(crate) fn postgres_value(row: &PgRow, index: usize) -> Result<Json, sqlx::Error> {
    let raw = row.try_get_raw(index)?;

    if raw.is_null() {
        return Ok(Json::Null);
    }

    if raw.format() != PgValueFormat::Text {
        return statement::postgres_value(row, index);
    }

    let name = raw.type_info().name().to_owned();
    let text = raw.as_str().map_err(sqlx::Error::Decode)?;
    let as_text = || Json::String(text.to_owned());

    Ok(match name.as_str() {
        "BOOL" => Json::Bool(text == "t"),
        "INT2" | "INT4" | "INT8" | "OID" => text
            .parse::<i64>()
            .map_or_else(|_| as_text(), |integer| json_value(Value::Int(integer))),
        "FLOAT4" | "FLOAT8" => text
            .parse::<f64>()
            .ok()
            .filter(|float| float.is_finite())
            .map_or_else(as_text, |float| json_value(Value::Float(float))),
        "BYTEA" => text
            .strip_prefix("\\x")
            .and_then(hex_bytes)
            .map_or_else(as_text, |bytes| json_value(Value::Bytes(bytes))),
        _ => as_text(),
    })
}

fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    hex.len()
        .is_multiple_of(2)
        .then(|| {
            (0..hex.len())
                .step_by(2)
                .map(|start| u8::from_str_radix(hex.get(start..start + 2)?, 16).ok())
                .collect()
        })
        .flatten()
}

/// The rows of a SELECT after the ones a run showed, read again from the offset in a read-only transaction.
///
/// # Errors
///
/// When the statement is not a single SELECT, a parameter has no value, or the database refuses it.
pub async fn page(
    database: &mut Database,
    sql: &str,
    bindings: &Bindings,
    offset: usize,
) -> Result<Vec<Vec<Json>>, String> {
    let query = select(sql, bindings, database.driver())?;
    let paged = query.within(
        "select * from (\n",
        &format!("\n) as opendb_query limit {ROW_LIMIT} offset {offset}"),
    );

    let (begin, end) = match database.driver() {
        Driver::Sqlite => ("PRAGMA query_only = ON", "PRAGMA query_only = OFF"),
        Driver::Mysql | Driver::Mariadb => ("START TRANSACTION READ ONLY", "ROLLBACK"),
        Driver::Pgsql => ("BEGIN TRANSACTION READ ONLY", "ROLLBACK"),
    };

    database
        .execute(begin)
        .await
        .map_err(|error| statement::error_message(&error))?;

    let rows = read(database, &paged, ROW_LIMIT, true).await;
    let ended = database.execute(end).await;

    let rows = rows.map_err(|error| statement::error_message(&error))?;
    ended.map_err(|error| statement::error_message(&error))?;

    Ok(rows.rows)
}

/// A single SELECT of the user, with the values of its parameters, refused otherwise with a message the page shows.
///
/// # Errors
///
/// When the statement is not a single SELECT, or a parameter has no value.
pub fn select(sql: &str, bindings: &Bindings, driver: Driver) -> Result<BoundQuery, String> {
    let query = BoundQuery::named(sql, bindings).map_err(|missing| {
        let names: Vec<String> = missing.iter().map(|name| format!(":{name}")).collect();

        json!({ "key": "tables.console.errors.missing_parameters", "params": { "parameters": names.join(", ") } })
            .to_string()
    })?;

    guards::assert_select(&query, driver)?;

    Ok(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_literal_of_postgres_holds_any_text() {
        assert_eq!(postgres_literal(&Json::Null), "NULL");
        assert_eq!(postgres_literal(&json!("l'été")), "$opendb$l'été$opendb$");
        assert_eq!(
            postgres_literal(&json!("a $opendb$ b")),
            "$opendb1$a $opendb$ b$opendb1$"
        );
        assert_eq!(
            postgres_literal(&json!("ends with $opendb")),
            "$opendb1$ends with $opendb$opendb1$"
        );
    }

    #[test]
    fn statements_that_may_give_rows_are_recognized() {
        assert!(GIVES_ROWS.is_match("  (select 1)"));
        assert!(GIVES_ROWS.is_match("insert into t values (1) returning id"));
        assert!(!GIVES_ROWS.is_match("update t set a = 1"));
        assert_eq!(hex_bytes("0aff"), Some(vec![10, 255]));
    }
}
