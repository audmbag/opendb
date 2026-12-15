//! A query of the agent run on the project's database without changing it, and the rows it gives as JSON, whatever the
//! types of their columns.

use laravel::db::sqlx::mysql::MySqlRow;
use laravel::db::sqlx::mysql::types::MySqlTime;
use laravel::db::sqlx::postgres::PgRow;
use laravel::db::sqlx::sqlite::SqliteRow;
use laravel::db::sqlx::types::time::{Date, OffsetDateTime, PrimitiveDateTime, Time};
use laravel::db::sqlx::types::{BigDecimal, Uuid};
use laravel::db::sqlx::{self, Column, Either, Executor, Row, Statement, TypeInfo, ValueRef};
use laravel::stream::TryStreamExt;
use serde_json::{Map, Value as Json};

use crate::ai::tools::bindings::BoundQuery;
use crate::cloning::connection::Database;
use crate::cloning::copy::{Read, Value, decode};
use crate::tables::rows::{JsonRow, json_value};

/// The rows a query gave, at most the limit asked.
#[derive(Debug, Default)]
pub struct ReadRows {
    pub rows: Vec<JsonRow>,
    /// Whether the query gave more rows than the limit.
    pub truncated: bool,
}

/// Run the query in a read-only transaction, always rolled back; SQLite, which has none, refuses any write the time
/// of the query. The error is the one of the database, as it gave it.
pub async fn read_only(database: &mut Database, query: &BoundQuery, limit: usize) -> Result<ReadRows, String> {
    read_only_or_error(database, query, limit)
        .await
        .map_err(|error| error_message(&error))
}

/// [`read_only`], with the error as the database gave it, its code included.
pub async fn read_only_or_error(
    database: &mut Database,
    query: &BoundQuery,
    limit: usize,
) -> Result<ReadRows, sqlx::Error> {
    let (begin, end) = match database {
        Database::Sqlite(_) => ("PRAGMA query_only = ON", "PRAGMA query_only = OFF"),
        Database::Mysql { .. } => ("START TRANSACTION READ ONLY", "ROLLBACK"),
        Database::Postgres(_) => ("BEGIN TRANSACTION READ ONLY", "ROLLBACK"),
    };

    database.execute(begin).await?;

    let rows = match database {
        Database::Mysql { connection, .. } => mysql_rows(connection, query, limit).await,
        Database::Postgres(connection) => postgres_rows(connection, query, limit).await,
        Database::Sqlite(connection) => sqlite_rows(connection, query, limit).await,
    };

    let ended = database.execute(end).await;

    let rows = rows?;
    ended?;

    Ok(rows)
}

/// The names of the columns the query gives, read from the statement the database prepares without running it: a
/// query that gives no row still names its columns.
pub async fn columns(database: &mut Database, query: &BoundQuery) -> Result<Vec<String>, String> {
    macro_rules! prepared_columns {
        ($connection:expr, $sql:expr) => {{
            let statement = (&mut *$connection)
                .prepare(sqlx::SqlSafeStr::into_sql_str(sqlx::AssertSqlSafe($sql)))
                .await
                .map_err(|error| error_message(&error))?;

            statement
                .columns()
                .iter()
                .map(|column| column.name().to_owned())
                .collect()
        }};
    }

    Ok(match database {
        Database::Mysql { connection, .. } => prepared_columns!(connection, query.sql_with(|_| "?".to_owned())),
        Database::Postgres(connection) => {
            prepared_columns!(connection, query.sql_with(|position| format!("${position}")))
        }
        Database::Sqlite(connection) => prepared_columns!(connection, query.sql_with(|_| "?".to_owned())),
    })
}

/// What the database says of a query it refused, or of a connection it lost.
pub fn error_message(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(database) => database.message().to_owned(),
        _ => error.to_string(),
    }
}

/// Bind the values of the query as they are: MySQL and SQLite convert them to the types of their columns.
macro_rules! bind_as_given {
    ($query:expr, $values:expr) => {{
        let mut query = $query;

        for value in $values {
            query = match value {
                Json::Null => query.bind(None::<String>),
                Json::Bool(value) => query.bind(*value),
                Json::Number(number) => match (number.as_i64(), number.as_f64()) {
                    (Some(integer), _) => query.bind(integer),
                    (None, Some(float)) if number.is_f64() => query.bind(float),
                    _ => query.bind(number.to_string()),
                },
                Json::String(text) => query.bind(text.clone()),
                other => query.bind(other.to_string()),
            };
        }

        query
    }};
}

/// Read at most one row more than the limit, to know whether the query gave more, without reading all of them.
macro_rules! limited_rows {
    ($stream:expr, $limit:expr, $value:expr) => {{
        let mut stream = $stream;
        let mut read = ReadRows::default();

        while let Some(row) = stream.try_next().await? {
            if read.rows.len() == $limit {
                read.truncated = true;
                break;
            }

            let mut values = Map::new();

            for (index, column) in row.columns().iter().enumerate() {
                values.insert(column.name().to_owned(), $value(&row, index)?);
            }

            read.rows.push(values);
        }

        Ok(read)
    }};
}

async fn mysql_rows(
    connection: &mut sqlx::MySqlConnection,
    query: &BoundQuery,
    limit: usize,
) -> Result<ReadRows, sqlx::Error> {
    let sql = sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned()));
    let statement = bind_as_given!(sqlx::query(sql), &query.values);

    limited_rows!(statement.fetch(connection), limit, mysql_value)
}

async fn sqlite_rows(
    connection: &mut sqlx::SqliteConnection,
    query: &BoundQuery,
    limit: usize,
) -> Result<ReadRows, sqlx::Error> {
    let sql = sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned()));
    let statement = bind_as_given!(sqlx::query(sql), &query.values);

    limited_rows!(statement.fetch(connection), limit, sqlite_value)
}

/// PostgreSQL types the values of a query and refuses a text compared to a number: each value is sent as text, cast
/// to the type the server infers for its place. A SELECT gives each row as the JSON PostgreSQL writes itself, which
/// knows every type, arrays and enums included; a numeric stays the text PostgreSQL writes, as MySQL gives a decimal.
async fn postgres_rows(
    connection: &mut sqlx::PgConnection,
    query: &BoundQuery,
    limit: usize,
) -> Result<ReadRows, sqlx::Error> {
    let sql = postgres_sql(connection, query).await?;
    let reads_rows = query
        .text()
        .get(..6)
        .is_some_and(|start| start.eq_ignore_ascii_case("select"))
        || query
            .text()
            .get(..4)
            .is_some_and(|start| start.eq_ignore_ascii_case("with"));

    let numeric = match reads_rows {
        true => numeric_columns(connection, &sql).await?,
        false => Vec::new(),
    };
    let sql = if reads_rows {
        format!(
            "select row_to_json(opendb_row)::text from (\n{sql}\n) as opendb_row limit {}",
            limit + 1
        )
    } else {
        sql
    };

    let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql));

    for value in &query.values {
        statement = statement.bind(match value {
            Json::Null => None,
            Json::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        });
    }

    if reads_rows {
        let mut read = ReadRows::default();
        let mut stream = statement.fetch(connection);

        while let Some(row) = stream.try_next().await? {
            if read.rows.len() == limit {
                read.truncated = true;
                break;
            }

            let text: String = row.try_get(0)?;

            read.rows
                .push(serde_json::from_str(&exact_numbers(&text, &numeric)).unwrap_or_default());
        }

        return Ok(read);
    }

    limited_rows!(statement.fetch(connection), limit, postgres_value)
}

/// The names of the numeric columns the statement gives, each written as JSON writes it, quotes included: PostgreSQL
/// prepares the statement without running it.
async fn numeric_columns(connection: &mut sqlx::PgConnection, sql: &str) -> Result<Vec<String>, sqlx::Error> {
    let prepared = (&mut *connection)
        .prepare(sqlx::SqlSafeStr::into_sql_str(sqlx::AssertSqlSafe(sql.to_owned())))
        .await?;

    Ok(prepared
        .columns()
        .iter()
        .filter(|column| matches!(column.type_info().name(), "NUMERIC" | "NUMERIC[]"))
        .map(|column| Json::String(column.name().to_owned()).to_string())
        .collect())
}

/// The JSON of a row with each number of a numeric column written as a text, as PostgreSQL wrote it: `12.50` keeps its
/// zero, as MySQL gives a decimal. So is any other number a 64-bit float or integer wouldn't keep exactly.
fn exact_numbers<'a>(json: &'a str, numeric: &[String]) -> std::borrow::Cow<'a, str> {
    let inexact = |number: &str| {
        let is_integer = !number.contains(['.', 'e', 'E']);

        if is_integer {
            return number.parse::<i64>().is_err() && number.parse::<u64>().is_err();
        }

        let mantissa = number.split(['e', 'E']).next().unwrap_or(number);
        let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();

        digits.trim_start_matches('0').trim_end_matches('0').len() > 15
    };

    let bytes = json.as_bytes();
    let mut rewritten: Option<String> = None;
    let mut copied = 0;
    let mut in_string = false;
    let mut index = 0;
    // The key of the row's column the value read belongs to: a string that opens a member of the row's object.
    let mut depth = 0;
    let mut expects_key = false;
    let mut key_start: Option<usize> = None;
    let mut in_numeric_column = false;

    while index < bytes.len() {
        let byte = bytes[index];

        if in_string {
            match byte {
                b'\\' => index += 1,
                b'"' => {
                    in_string = false;

                    if let Some(start) = key_start.take() {
                        in_numeric_column = numeric.iter().any(|name| *name == json[start..=index]);
                    }
                }
                _ => {}
            }
        } else if byte == b'"' {
            in_string = true;

            if depth == 1 && expects_key {
                key_start = Some(index);
                expects_key = false;
            }
        } else if matches!(byte, b'{' | b'[') {
            depth += 1;
            expects_key = depth == 1;
        } else if matches!(byte, b'}' | b']') {
            depth -= 1;
        } else if byte == b',' {
            expects_key = depth == 1;
        } else if byte == b'-' || byte.is_ascii_digit() {
            let end = bytes[index..]
                .iter()
                .position(|byte| !matches!(byte, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
                .map_or(bytes.len(), |length| index + length);
            let number = &json[index..end];

            if in_numeric_column || inexact(number) {
                let text = rewritten.get_or_insert_with(|| String::with_capacity(json.len() + 16));

                text.push_str(&json[copied..index]);
                text.push('"');
                text.push_str(number);
                text.push('"');
                copied = end;
            }

            index = end;
            continue;
        }

        index += 1;
    }

    match rewritten {
        Some(mut text) => {
            text.push_str(&json[copied..]);
            text.into()
        }
        None => json.into(),
    }
}

/// The query with each value cast to the type the server infers for its place, so that a value sent as text compares
/// to a number.
async fn postgres_sql(connection: &mut sqlx::PgConnection, query: &BoundQuery) -> Result<String, sqlx::Error> {
    let numbered = query.sql_with(|position| format!("${position}"));
    let types: Vec<Option<String>> = if query.values.is_empty() {
        Vec::new()
    } else {
        let prepared = (&mut *connection)
            .prepare(sqlx::SqlSafeStr::into_sql_str(sqlx::AssertSqlSafe(numbered)))
            .await?;

        match prepared.parameters() {
            Some(Either::Left(types)) => types.iter().map(|info| castable(info.name())).collect(),
            _ => Vec::new(),
        }
    };

    Ok(query.sql_with(|position| match types.get(position - 1) {
        Some(Some(name)) => format!("cast(${position} as {name})"),
        _ => format!("${position}"),
    }))
}

/// Run a query that changes the database, committed at once, and give the number of rows it changed. A query without
/// values runs as text: MySQL prepares neither a procedure nor a trigger.
pub async fn write(database: &mut Database, query: &BoundQuery) -> Result<u64, sqlx::Error> {
    if query.values.is_empty() {
        let sql = sqlx::AssertSqlSafe(query.text().to_owned());

        return Ok(match database {
            Database::Mysql { connection, .. } => sqlx::raw_sql(sql).execute(connection).await?.rows_affected(),
            Database::Postgres(connection) => sqlx::raw_sql(sql).execute(connection).await?.rows_affected(),
            Database::Sqlite(connection) => sqlx::raw_sql(sql).execute(connection).await?.rows_affected(),
        });
    }

    Ok(match database {
        Database::Mysql { connection, .. } => {
            let sql = sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned()));

            bind_as_given!(sqlx::query(sql), &query.values)
                .execute(connection)
                .await?
                .rows_affected()
        }
        Database::Sqlite(connection) => {
            let sql = sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned()));

            bind_as_given!(sqlx::query(sql), &query.values)
                .execute(connection)
                .await?
                .rows_affected()
        }
        Database::Postgres(connection) => {
            let sql = postgres_sql(connection, query).await?;
            let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql));

            for value in &query.values {
                statement = statement.bind(match value {
                    Json::Null => None,
                    Json::String(text) => Some(text.clone()),
                    other => Some(other.to_string()),
                });
            }

            statement.execute(connection).await?.rows_affected()
        }
    })
}

/// What an INSERT wrote: the row it gives back with `RETURNING *` in PostgreSQL and SQLite, or the key MySQL numbered.
#[derive(Debug, Default)]
pub struct Inserted {
    pub row: Option<JsonRow>,
    pub last_insert_id: Option<u64>,
}

/// Run an INSERT, committed at once. In PostgreSQL and SQLite, the query ends with `RETURNING *`.
pub async fn insert(database: &mut Database, query: &BoundQuery) -> Result<Inserted, sqlx::Error> {
    match database {
        Database::Mysql { connection, .. } => {
            let sql = sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned()));
            let result = bind_as_given!(sqlx::query(sql), &query.values)
                .execute(connection)
                .await?;

            Ok(Inserted {
                row: None,
                last_insert_id: Some(result.last_insert_id()),
            })
        }
        Database::Sqlite(connection) => Ok(Inserted {
            row: sqlite_rows(connection, query, 1).await?.rows.pop(),
            last_insert_id: None,
        }),
        // The row as the JSON PostgreSQL writes itself, as a SELECT gives it.
        Database::Postgres(connection) => {
            let sql = postgres_sql(connection, query).await?;
            let numeric = numeric_columns(connection, &sql).await?;
            let sql = format!(
                "with opendb_created as (\n{sql}\n) select row_to_json(opendb_created)::text from opendb_created"
            );
            let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql));

            for value in &query.values {
                statement = statement.bind(match value {
                    Json::Null => None,
                    Json::String(text) => Some(text.clone()),
                    other => Some(other.to_string()),
                });
            }

            let row = match statement.fetch_optional(connection).await? {
                Some(row) => serde_json::from_str(&exact_numbers(&row.try_get::<String, _>(0)?, &numeric)).ok(),
                None => None,
            };

            Ok(Inserted {
                row,
                last_insert_id: None,
            })
        }
    }
}

/// The number of rows the query would change, run in a transaction always rolled back. The caller makes sure that
/// everything the query changes can be rolled back.
pub async fn rows_changed_without_writing(database: &mut Database, query: &BoundQuery) -> Result<u64, sqlx::Error> {
    database
        .execute(match database {
            Database::Mysql { .. } => "START TRANSACTION",
            Database::Postgres(_) | Database::Sqlite(_) => "BEGIN",
        })
        .await?;

    let changed = write(database, query).await;
    let rolled_back = database.execute("ROLLBACK").await;

    let changed = changed?;
    rolled_back?;

    Ok(changed)
}

/// The type a value is cast to, as PostgreSQL names it: none for one it could not infer, or whose name could not be
/// written as is. A `bit` without its length is one bit: its bits are cast to `varbit`, which the column's `bit(n)`
/// takes.
fn castable(name: &str) -> Option<String> {
    let plain = !name.is_empty()
        && name
            .trim_end_matches("[]")
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == ' ');

    match name {
        _ if !plain => None,
        "UNKNOWN" | "VOID" | "TEXT" => None,
        "BIT" | "BIT[]" => Some(name.replacen("BIT", "VARBIT", 1)),
        _ => Some(name.to_owned()),
    }
}

pub(crate) fn sqlite_value(row: &SqliteRow, index: usize) -> Result<Json, sqlx::Error> {
    decode(row, index, Read::Dynamic).map(json_value)
}

/// A value of MySQL as the grid shows it: numbers as numbers, dates and times as their text, bytes in hexadecimal.
pub(crate) fn mysql_value(row: &MySqlRow, index: usize) -> Result<Json, sqlx::Error> {
    let raw = row.try_get_raw(index)?;

    if raw.is_null() {
        return Ok(Json::Null);
    }

    let name = raw.type_info().name().to_owned();

    Ok(match name.as_str() {
        unsigned if unsigned.ends_with("UNSIGNED") => {
            let value = row.try_get_unchecked::<u64, _>(index)?;

            i64::try_from(value).map_or_else(
                |_| Json::String(value.to_string()),
                |value| json_value(Value::Int(value)),
            )
        }
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" => {
            json_value(Value::Int(row.try_get_unchecked::<i64, _>(index)?))
        }
        "FLOAT" | "DOUBLE" => json_value(Value::Float(row.try_get_unchecked::<f64, _>(index)?)),
        "DATE" => Json::String(date_text(row.try_get::<Date, _>(index)?)),
        // Unchecked: sqlx refuses to read a TIMESTAMP as a date and time without a zone, though it is sent as one.
        "DATETIME" | "TIMESTAMP" => Json::String(date_time_text(row.try_get_unchecked::<PrimitiveDateTime, _>(index)?)),
        "TIME" => Json::String(row.try_get::<MySqlTime, _>(index)?.to_string()),
        "GEOMETRY" | "BIT" | "VECTOR" => json_value(Value::Bytes(row.try_get_unchecked::<Vec<u8>, _>(index)?)),
        // A binary column holding readable text, such as the JSON of MariaDB, shows it; other bytes in hexadecimal.
        _ => readable(row.try_get_unchecked::<Vec<u8>, _>(index)?),
    })
}

/// Bytes as text when they are readable, in hexadecimal otherwise.
pub(crate) fn readable(bytes: Vec<u8>) -> Json {
    match String::from_utf8(bytes) {
        Ok(text)
            if !text
                .chars()
                .any(|character| character.is_control() && !matches!(character, '\t' | '\n' | '\r')) =>
        {
            Json::String(text)
        }
        Ok(text) => json_value(Value::Bytes(text.into_bytes())),
        Err(error) => json_value(Value::Bytes(error.into_bytes())),
    }
}

/// A value of PostgreSQL out of a statement that is not a SELECT, such as EXPLAIN or SHOW, which give text, numbers
/// and JSON. Another type is named rather than read.
pub(crate) fn postgres_value(row: &PgRow, index: usize) -> Result<Json, sqlx::Error> {
    let raw = row.try_get_raw(index)?;

    if raw.is_null() {
        return Ok(Json::Null);
    }

    let name = raw.type_info().name().to_owned();

    Ok(match name.as_str() {
        "BOOL" => Json::Bool(row.try_get(index)?),
        "INT2" => json_value(Value::Int(row.try_get::<i16, _>(index)?.into())),
        "INT4" => json_value(Value::Int(row.try_get::<i32, _>(index)?.into())),
        "INT8" => json_value(Value::Int(row.try_get(index)?)),
        "FLOAT4" => json_value(Value::Float(row.try_get::<f32, _>(index)?.into())),
        "FLOAT8" => json_value(Value::Float(row.try_get(index)?)),
        "NUMERIC" => Json::String(row.try_get::<BigDecimal, _>(index)?.to_string()),
        "JSON" | "JSONB" => row.try_get::<Json, _>(index)?,
        "UUID" => Json::String(row.try_get::<Uuid, _>(index)?.to_string()),
        "DATE" => Json::String(date_text(row.try_get::<Date, _>(index)?)),
        "TIME" => Json::String(time_text(row.try_get::<Time, _>(index)?)),
        "TIMESTAMP" => Json::String(date_time_text(row.try_get::<PrimitiveDateTime, _>(index)?)),
        "TIMESTAMPTZ" => {
            let moment = row.try_get::<OffsetDateTime, _>(index)?;

            Json::String(format!(
                "{}+00",
                date_time_text(PrimitiveDateTime::new(moment.date(), moment.time()))
            ))
        }
        "BYTEA" => json_value(Value::Bytes(row.try_get(index)?)),
        "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" | "CHAR" | "UNKNOWN" => Json::String(row.try_get(index)?),
        other => Json::String(format!("({other})")),
    })
}

fn date_text(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), u8::from(date.month()), date.day())
}

fn time_text(time: Time) -> String {
    let seconds = format!("{:02}:{:02}:{:02}", time.hour(), time.minute(), time.second());

    match time.microsecond() {
        0 => seconds,
        micro => format!("{seconds}.{micro:06}"),
    }
}

fn date_time_text(moment: PrimitiveDateTime) -> String {
    format!("{} {}", date_text(moment.date()), time_text(moment.time()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_numbers_a_float_would_round_are_kept_as_texts() {
        let row = r#"{"big":123456789012345678901234567890.123456789,"price":12.50,"id":9223372036854775807,"huge":99999999999999999999,"note":"1.23456789012345678 \"x\"","list":[1.5,-0.000000000000000012345678901234567]}"#;

        assert_eq!(
            exact_numbers(row, &[]),
            r#"{"big":"123456789012345678901234567890.123456789","price":12.50,"id":9223372036854775807,"huge":"99999999999999999999","note":"1.23456789012345678 \"x\"","list":[1.5,"-0.000000000000000012345678901234567"]}"#
        );
        assert!(matches!(
            exact_numbers(r#"{"a":1.5}"#, &[]),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn the_numbers_of_a_numeric_column_are_kept_as_postgres_wrote_them() {
        let row = r#"{"total":310.00,"meta":{"total":3.0},"prices":[1.10,2],"score":1.50,"a,\"b":7.0}"#;
        let numeric = ["total", "prices", "a,\"b"].map(|name| Json::String(name.to_owned()).to_string());

        assert_eq!(
            exact_numbers(row, &numeric),
            r#"{"total":"310.00","meta":{"total":3.0},"prices":["1.10","2"],"score":1.50,"a,\"b":"7.0"}"#
        );
    }

    #[test]
    fn only_a_type_postgres_inferred_and_written_plainly_is_cast_to() {
        assert_eq!(castable("INT4"), Some("INT4".to_owned()));
        assert_eq!(castable("TIMESTAMPTZ"), Some("TIMESTAMPTZ".to_owned()));
        assert_eq!(castable("INT4[]"), Some("INT4[]".to_owned()));
        assert_eq!(castable("BIT"), Some("VARBIT".to_owned()));
        assert_eq!(castable("BIT[]"), Some("VARBIT[]".to_owned()));
        assert_eq!(castable("TEXT"), None);
        assert_eq!(castable("UNKNOWN"), None);
        assert_eq!(castable("weird\"type"), None);
    }

    #[test]
    fn dates_and_times_are_written_as_sql_writes_them() {
        let moment = PrimitiveDateTime::new(
            Date::from_ordinal_date(2026, 66).unwrap(),
            Time::from_hms_micro(9, 5, 0, 1500).unwrap(),
        );

        assert_eq!(date_time_text(moment), "2026-03-07 09:05:00.001500");
        assert_eq!(time_text(Time::from_hms(23, 0, 9).unwrap()), "23:00:09");
    }
}
