//! The rows of a table as the grid shows them, their number, and one row with its relations.

use laravel::db::sqlx::{self, Row};
use laravel::stream::{BoxStream, Stream, StreamExt, TryStreamExt, try_stream};
use serde::Serialize;
use serde_json::{Map, Number, Value as Json};

use crate::cloning::connection::Database;
use crate::cloning::copy::{Read, Value, decode, read_as};
use crate::cloning::schema::TableSchema;
use crate::query_console::export::{ResultFormat, Writer};
use crate::tables::query::{self, Statement};
use crate::tables::view::TableView;
use crate::tables::{Browser, TableError};

/// Past this estimate of the engine, a table without filters isn't counted: counting means reading all of it.
pub const EXACT_COUNT_BELOW: i64 = 200_000;

/// The relations of a row counted, at most: each one is a query.
pub const MAX_INCOMING_RELATIONS: usize = 20;

/// A JavaScript number holds integers exactly up to 2^53: larger ones are sent as text.
const LARGEST_EXACT_INTEGER: u64 = 1 << 53;

/// The bytes of a binary value shown, at most.
const SHOWN_BYTES: usize = 512;

pub type JsonRow = Map<String, Json>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowsPage {
    pub rows: Vec<JsonRow>,
    pub page: u32,
    pub per_page: u32,
    pub has_more: bool,
    /// The statement that reads the page, with its values written in.
    pub sql: String,
}

#[derive(Debug, Serialize)]
pub struct RowCount {
    pub total: i64,
    pub estimated: bool,
}

/// A row with the rows it references and the number of rows referencing it, to browse its relations.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectedRecord {
    pub table: String,
    pub primary_key: Vec<String>,
    pub key: JsonRow,
    pub values: JsonRow,
    pub outgoing: Vec<Outgoing>,
    pub incoming: Vec<Incoming>,
}

#[derive(Debug, Serialize)]
pub struct Outgoing {
    pub columns: Vec<String>,
    pub table: String,
    pub key: JsonRow,
}

#[derive(Debug, Serialize)]
pub struct Incoming {
    pub table: String,
    pub columns: Vec<String>,
    pub key: JsonRow,
    pub count: i64,
}

/// The page of rows of the view. One row more than the page is read to know whether another one follows, without
/// counting the whole table.
pub async fn page(browser: &mut Browser, table: &str, view: &TableView) -> Result<RowsPage, TableError> {
    let table = browser.table(table)?.clone();
    let statement = query::page(browser.database.family(), &table, view)?;
    let mut rows = fetch(&mut browser.database, &table, &statement).await?;
    let per_page = view.per_page as usize;
    let has_more = rows.len() > per_page;

    rows.truncate(per_page);

    Ok(RowsPage {
        rows,
        page: view.page,
        per_page: view.per_page,
        has_more,
        sql: statement.readable,
    })
}

/// The number of rows of the view. Without filters, a large table is trusted to the statistics of its engine, and its
/// total is marked as estimated.
pub async fn count(browser: &mut Browser, table: &str, view: &TableView) -> Result<RowCount, TableError> {
    let table = browser.table(table)?.clone();

    if view.filters.is_empty()
        && let Some(estimate) = estimated_rows(&mut browser.database, &table.name).await?
        && estimate >= EXACT_COUNT_BELOW
    {
        return Ok(RowCount {
            total: estimate,
            estimated: true,
        });
    }

    let statement = query::count(browser.database.family(), &table, view)?;

    Ok(RowCount {
        total: count_rows(&mut browser.database, &statement).await?,
        estimated: false,
    })
}

/// The row whose columns hold the values of the key, usually those of its primary key. The relations with a hidden
/// table are left out, as the agent may not follow them.
pub async fn record(
    browser: &mut Browser,
    table: &str,
    key: &JsonRow,
    hidden_tables: &[String],
) -> Result<InspectedRecord, TableError> {
    let table = browser.table(table)?.clone();
    let family = browser.database.family();

    if key.is_empty() || key.keys().any(|name| table.column(name).is_none()) {
        return Err(TableError::InvalidKey {
            table: table.name.clone(),
            columns: table
                .columns
                .iter()
                .map(|column| column.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        });
    }

    let statement = query::matching(family, &table, &text_values(key), Some(1))?;
    let row = fetch(&mut browser.database, &table, &statement)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| TableError::RecordNotFound {
            table: table.name.clone(),
            key: Json::Object(key.clone()).to_string(),
        })?;

    let outgoing = table
        .foreign_keys
        .iter()
        .filter(|foreign_key| !hidden_tables.contains(&foreign_key.referenced_table))
        .filter_map(|foreign_key| {
            Some(Outgoing {
                columns: foreign_key.columns.clone(),
                table: foreign_key.referenced_table.clone(),
                key: related_key(&foreign_key.referenced_columns, &foreign_key.columns, &row)?,
            })
        })
        .collect();

    let mut incoming = Vec::new();

    let references = browser
        .schema
        .tables
        .iter()
        .filter(|other| !hidden_tables.contains(&other.name))
        .flat_map(|other| {
            other
                .foreign_keys
                .iter()
                .filter(|foreign_key| foreign_key.referenced_table == table.name)
                .map(move |foreign_key| (other, foreign_key))
        });

    for (other, foreign_key, key) in references
        .filter_map(|(other, foreign_key)| {
            Some((
                other,
                foreign_key,
                related_key(&foreign_key.columns, &foreign_key.referenced_columns, &row)?,
            ))
        })
        .take(MAX_INCOMING_RELATIONS)
        .collect::<Vec<_>>()
    {
        let statement = query::count_matching(family, other, &text_values(&key))?;
        let count = count_rows(&mut browser.database, &statement).await?;

        incoming.push(Incoming {
            table: other.name.clone(),
            columns: foreign_key.columns.clone(),
            key,
            count,
        });
    }

    Ok(InspectedRecord {
        table: table.name.clone(),
        primary_key: table.primary_key.clone(),
        key: key.clone(),
        values: row,
        outgoing,
        incoming,
    })
}

/// The key of a related row: its columns named as given, holding the values of the row's own columns. None when one
/// of them is NULL, as the row then references nothing.
fn related_key(names: &[String], columns: &[String], row: &JsonRow) -> Option<JsonRow> {
    names
        .iter()
        .zip(columns)
        .map(|(name, column)| match row.get(column) {
            None | Some(Json::Null) => None,
            Some(value) => Some((name.clone(), value.clone())),
        })
        .collect()
}

/// The values of a key as the statements bind them: as text, which each engine converts to the type of its column.
fn text_values(key: &JsonRow) -> Vec<(String, String)> {
    key.iter()
        .map(|(name, value)| {
            let text = match value {
                Json::String(text) => text.clone(),
                other => other.to_string(),
            };

            (name.clone(), text)
        })
        .collect()
}

macro_rules! bound {
    ($statement:expr) => {{
        let mut query = sqlx::query(sqlx::AssertSqlSafe($statement.sql.clone()));

        for param in &$statement.params {
            query = query.bind(param.clone());
        }

        query
    }};
}

/// Every row of the view as CSV or JSON, written while the database sends them: never all in memory. The connection is
/// closed once the last row is written.
pub fn export(
    mut database: Database,
    table: TableSchema,
    statement: Statement,
    format: ResultFormat,
) -> impl Stream<Item = Result<String, sqlx::Error>> + Send + 'static {
    try_stream! {
        let family = database.family();
        let reads: Vec<Read> = table.columns.iter().map(|column| read_as(family, &column.kind)).collect();
        let mut writer = Writer::new(format, table.columns.iter().map(|column| column.name.clone()).collect());

        yield writer.start();

        let mut rows = exported_rows(&mut database, &statement, &reads);

        while let Some(values) = rows.try_next().await? {
            if let Some(chunk) = writer.row(&values) {
                yield chunk;
            }
        }

        drop(rows);

        yield writer.end();

        database.close().await;
    }
}

/// The values of each row of the statement, as the database sends them.
fn exported_rows<'a>(
    database: &'a mut Database,
    statement: &Statement,
    reads: &'a [Read],
) -> BoxStream<'a, Result<Vec<Json>, sqlx::Error>> {
    match database {
        Database::Mysql { connection, .. } => bound!(statement)
            .fetch(&mut *connection)
            .and_then(move |row| async move { exported_values(&row, reads) })
            .boxed(),
        Database::Postgres(connection) => bound!(statement)
            .fetch(&mut *connection)
            .and_then(move |row| async move { exported_values(&row, reads) })
            .boxed(),
        Database::Sqlite(connection) => bound!(statement)
            .fetch(&mut *connection)
            .and_then(move |row| async move { exported_values(&row, reads) })
            .boxed(),
    }
}

/// The values of a row as an export writes them: bytes whole, in hexadecimal.
fn exported_values<R>(row: &R, reads: &[Read]) -> Result<Vec<Json>, sqlx::Error>
where
    R: Row,
    usize: sqlx::ColumnIndex<R>,
    for<'r> bool: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> f64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Vec<u8>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    reads
        .iter()
        .enumerate()
        .map(|(index, read)| {
            Ok(match decode(row, index, *read)? {
                Value::Bytes(bytes) => Json::String(format!(
                    "0x{}",
                    bytes.iter().map(|byte| format!("{byte:02X}")).collect::<String>()
                )),
                value => json_value(value),
            })
        })
        .collect()
}

/// The rows of a statement reading every column of the table, each value as the grid shows it.
async fn fetch(
    database: &mut Database,
    table: &TableSchema,
    statement: &Statement,
) -> Result<Vec<JsonRow>, TableError> {
    let family = database.family();
    let reads: Vec<Read> = table
        .columns
        .iter()
        .map(|column| read_as(family, &column.kind))
        .collect();
    let names: Vec<&str> = table.columns.iter().map(|column| column.name.as_str()).collect();

    Ok(match database {
        Database::Mysql { connection, .. } => rows(bound!(statement).fetch_all(connection).await?, &names, &reads)?,
        Database::Postgres(connection) => rows(bound!(statement).fetch_all(connection).await?, &names, &reads)?,
        Database::Sqlite(connection) => rows(bound!(statement).fetch_all(connection).await?, &names, &reads)?,
    })
}

async fn count_rows(database: &mut Database, statement: &Statement) -> Result<i64, TableError> {
    macro_rules! scalar {
        ($connection:expr) => {{
            let row = bound!(statement).fetch_one($connection).await?;

            row.try_get::<i64, _>(0)?
        }};
    }

    Ok(match database {
        Database::Mysql { connection, .. } => scalar!(connection),
        Database::Postgres(connection) => scalar!(connection),
        Database::Sqlite(connection) => scalar!(connection),
    })
}

/// The number of rows the engine's statistics give the table, when it keeps any.
async fn estimated_rows(database: &mut Database, table: &str) -> Result<Option<i64>, TableError> {
    let estimate: Option<i64> = match database {
        Database::Mysql { connection, .. } => sqlx::query_scalar(
            "select cast(table_rows as signed) from information_schema.tables \
             where table_schema = database() and table_name = ?",
        )
        .bind(table)
        .fetch_optional(connection)
        .await?
        .flatten(),
        Database::Postgres(connection) => {
            sqlx::query_scalar(
                "select c.reltuples::bigint from pg_class c join pg_namespace n on n.oid = c.relnamespace \
             where c.relname = $1 and n.nspname = any(current_schemas(false)) limit 1",
            )
            .bind(table)
            .fetch_optional(connection)
            .await?
        }
        Database::Sqlite(_) => None,
    };

    // PostgreSQL answers -1 for a table it never analysed.
    Ok(estimate.filter(|estimate| *estimate >= 0))
}

fn rows<R>(rows: Vec<R>, names: &[&str], reads: &[Read]) -> Result<Vec<JsonRow>, sqlx::Error>
where
    R: Row,
    usize: sqlx::ColumnIndex<R>,
    for<'r> bool: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> f64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Vec<u8>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    rows.iter()
        .map(|row| {
            names
                .iter()
                .zip(reads)
                .enumerate()
                .map(|(index, (name, read))| Ok(((*name).to_owned(), json_value(decode(row, index, *read)?))))
                .collect()
        })
        .collect()
}

/// A value as the grid shows it. Bytes are written in hexadecimal, as in SQL, and only their beginning when they are
/// long.
pub(crate) fn json_value(value: Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(value) => Json::Bool(value),
        Value::Int(value) if value.unsigned_abs() <= LARGEST_EXACT_INTEGER => Json::Number(value.into()),
        Value::Int(value) => Json::String(value.to_string()),
        Value::Float(value) => Number::from_f64(value).map_or_else(|| Json::String(value.to_string()), Json::Number),
        Value::Text(text) => Json::String(text),
        Value::Bytes(bytes) => {
            let shown: String = bytes
                .iter()
                .take(SHOWN_BYTES)
                .map(|byte| format!("{byte:02X}"))
                .collect();
            let rest = if bytes.len() > SHOWN_BYTES { "…" } else { "" };

            Json::String(format!("0x{shown}{rest}"))
        }
    }
}
