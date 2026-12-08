//! The copy of the rows of a table: read as a stream from the source, written in batches into the target, inside one
//! transaction, so that a failed or cancelled copy leaves the target table as it was.

use laravel::db::sqlx::{self, Row, TypeInfo, ValueRef};
use laravel::stream::TryStreamExt;

use crate::cloning::anonymisation::RowAnonymiser;
use crate::cloning::connection::{Database, quote};
use crate::cloning::progress::CloningProgress;
use crate::cloning::schema::{ColumnSchema, Family, Kind, TableSchema};

/// The most rows of one insert; fewer when the table has many columns, under the engines' limit of parameters.
const BATCH_ROWS: usize = 1000;
const BATCH_PARAMETERS: usize = 30_000;

#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error("The cloning was cancelled")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

impl From<sqlx::Error> for CopyError {
    fn from(error: sqlx::Error) -> Self {
        Self::Failed(match &error {
            sqlx::Error::Database(database) => database.message().to_owned(),
            _ => error.to_string(),
        })
    }
}

/// A value on its way from one engine to another.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
}

/// How the source gives a column: its integers and bytes as they are, everything else as text.
#[derive(Clone, Copy)]
pub(crate) enum Read {
    Bool,
    Int,
    Bytes,
    Text,
    /// SQLite gives each value with its own type, whatever its column declares.
    Dynamic,
}

pub(crate) fn read_as(family: Family, kind: &Kind) -> Read {
    match (family, kind) {
        (Family::Sqlite, _) => Read::Dynamic,
        (Family::Postgres, Kind::Boolean) => Read::Bool,
        (Family::Mysql, Kind::Boolean) => Read::Int,
        (_, Kind::SmallInt | Kind::Integer | Kind::BigInt) => Read::Int,
        (_, Kind::Binary) => Read::Bytes,
        _ => Read::Text,
    }
}

pub(crate) fn select_expression(family: Family, column: &ColumnSchema) -> String {
    let name = quote(family, &column.name);

    match (family, read_as(family, &column.kind)) {
        (Family::Mysql, _) if column.kind == Kind::Geometry => format!("st_astext({name})"),
        (Family::Mysql, _) if let Kind::Bits(bits) = column.kind => format!("lpad(bin({name}), {bits}, '0')"),
        (Family::Mysql, Read::Int) => format!("cast({name} as signed)"),
        (Family::Mysql, Read::Text) => format!("cast({name} as char)"),
        (Family::Postgres, Read::Int) => format!("{name}::bigint"),
        // In UTC, without its offset, that MySQL and SQLite wouldn't read.
        (Family::Postgres, Read::Text) if column.kind == Kind::TimestampTz => {
            format!("({name} at time zone 'UTC')::text")
        }
        // As PostgreSQL shows it, without the `/32` of a single address its cast to text adds.
        (Family::Postgres, Read::Text) if column.native == "inet" => format!("abbrev({name})"),
        (Family::Postgres, Read::Text) => format!("{name}::text"),
        _ => name,
    }
}

/// How the copy reads a column: as the grid shows it, but a MySQL spatial or bit value as its own bytes into MySQL, which
/// takes them back as they are, with the spatial reference of a geometry, and a PostgreSQL time with its time zone in
/// UTC into another engine.
pub(crate) fn copy_read(source: Family, target: Family, column: &ColumnSchema) -> (String, Read) {
    match column.kind {
        Kind::Geometry | Kind::Bits(_) if source == target => (quote(source, &column.name), Read::Bytes),
        // In UTC, without its offset, as for a time stamp: the other engines have no time with a time zone.
        Kind::Time if source == Family::Postgres && target != source && column.native.contains("with time zone") => (
            format!("({} at time zone 'UTC')::time::text", quote(source, &column.name)),
            Read::Text,
        ),
        _ => (select_expression(source, column), read_as(source, &column.kind)),
    }
}

/// The columns of the source the target has too, in the order of the source, with the target's own. A generated column
/// of the source is copied into a column the target doesn't compute.
pub fn shared_columns<'a>(
    source_table: &'a TableSchema,
    target_table: &'a TableSchema,
) -> Vec<(&'a ColumnSchema, &'a ColumnSchema)> {
    source_table
        .columns
        .iter()
        .filter_map(|column| {
            target_table
                .stored_columns()
                .find(|target| target.name == column.name)
                .map(|target| (column, target))
        })
        .collect()
}

/// Copy the rows of the given columns of the table, transformed by the anonymisation if it changes some of them. The rows the
/// target had are deleted first, in the same transaction.
pub async fn copy_table(
    source: &mut Database,
    target: &mut Database,
    source_table: &TableSchema,
    target_table: &TableSchema,
    columns: &[(&ColumnSchema, &ColumnSchema)],
    anonymiser: Option<RowAnonymiser<'_>>,
    progress: &CloningProgress,
) -> Result<u64, CopyError> {
    target.execute("begin").await?;

    let copied = copy_rows(
        source,
        target,
        source_table,
        target_table,
        columns,
        anonymiser,
        progress,
    )
    .await;

    match copied {
        Ok(rows) => {
            target.execute("commit").await?;

            Ok(rows)
        }
        Err(error) => {
            let _ = target.execute("rollback").await;

            Err(error)
        }
    }
}

async fn copy_rows(
    source: &mut Database,
    target: &mut Database,
    source_table: &TableSchema,
    target_table: &TableSchema,
    columns: &[(&ColumnSchema, &ColumnSchema)],
    mut anonymiser: Option<RowAnonymiser<'_>>,
    progress: &CloningProgress,
) -> Result<u64, CopyError> {
    let target_family = target.family();

    target
        .execute(&format!("delete from {}", quote(target_family, &target_table.name)))
        .await?;

    if columns.is_empty() {
        return Ok(0);
    }

    let source_family = source.family();
    let (expressions, reads): (Vec<String>, Vec<Read>) = columns
        .iter()
        .map(|(column, _)| copy_read(source_family, target_family, column))
        .unzip();
    let select = format!(
        "select {} from {}",
        expressions.join(", "),
        quote(source_family, &source_table.name)
    );
    let writer = Writer::new(target_family, target_table, columns);
    let mut batch: Vec<Vec<Value>> = Vec::with_capacity(writer.batch_rows);
    let mut copied: u64 = 0;
    let select = sqlx::AssertSqlSafe(select);

    macro_rules! stream {
        ($connection:expr) => {{
            let mut rows = sqlx::query(select).fetch($connection);

            while let Some(row) = rows.try_next().await? {
                let mut values = reads
                    .iter()
                    .enumerate()
                    .map(|(index, read)| decode(&row, index, *read))
                    .collect::<Result<Vec<_>, sqlx::Error>>()?;

                if let Some(anonymiser) = anonymiser.as_mut() {
                    anonymiser
                        .apply(&mut values)
                        .map_err(|error| CopyError::Failed(error.message()))?;
                }

                batch.push(writer.convert(values, source_family)?);

                if batch.len() == writer.batch_rows {
                    if progress.is_cancelled() {
                        return Err(CopyError::Cancelled);
                    }

                    copied += writer.insert(target, std::mem::take(&mut batch)).await?;
                    progress.rows_copied(copied);
                }
            }
        }};
    }

    match source {
        Database::Mysql { connection, .. } => stream!(&mut *connection),
        Database::Postgres(connection) => stream!(&mut *connection),
        Database::Sqlite(connection) => stream!(&mut *connection),
    }

    if !batch.is_empty() {
        copied += writer.insert(target, batch).await?;
        progress.rows_copied(copied);
    }

    Ok(copied)
}

pub(crate) fn decode<R>(row: &R, index: usize, read: Read) -> Result<Value, sqlx::Error>
where
    R: Row,
    usize: sqlx::ColumnIndex<R>,
    for<'r> bool: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> f64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Vec<u8>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    let read = match read {
        Read::Dynamic => {
            let raw = row.try_get_raw(index)?;

            if raw.is_null() {
                return Ok(Value::Null);
            }

            match raw.type_info().name() {
                "INTEGER" => Read::Int,
                "REAL" => return row.try_get::<f64, _>(index).map(Value::Float),
                "BLOB" => Read::Bytes,
                _ => Read::Text,
            }
        }
        read => read,
    };

    Ok(match read {
        Read::Bool => row.try_get::<Option<bool>, _>(index)?.map_or(Value::Null, Value::Bool),
        Read::Int => row.try_get::<Option<i64>, _>(index)?.map_or(Value::Null, Value::Int),
        // Unchecked, as sqlx would refuse the bytes of a MySQL geometry or bit, which are bytes all the same.
        Read::Bytes => row
            .try_get_unchecked::<Option<Vec<u8>>, _>(index)?
            .map_or(Value::Null, Value::Bytes),
        Read::Text | Read::Dynamic => row
            .try_get::<Option<String>, _>(index)?
            .map_or(Value::Null, Value::Text),
    })
}

/// The inserts into one table of the target.
struct Writer {
    family: Family,
    /// `insert into t (a, b) values`, the rows of each batch after it.
    prefix: String,
    /// The placeholder of each column: PostgreSQL casts each value to the type of its column.
    casts: Vec<Option<String>>,
    kinds: Vec<Kind>,
    names: Vec<String>,
    batch_rows: usize,
}

impl Writer {
    fn new(family: Family, table: &TableSchema, columns: &[(&ColumnSchema, &ColumnSchema)]) -> Self {
        let names: Vec<_> = columns.iter().map(|(_, column)| quote(family, &column.name)).collect();
        let identity = family == Family::Postgres && columns.iter().any(|(_, column)| column.auto_increment);

        Self {
            family,
            prefix: format!(
                "insert into {} ({}){} values ",
                quote(family, &table.name),
                names.join(", "),
                if identity { " overriding system value" } else { "" }
            ),
            casts: columns
                .iter()
                .map(|(_, column)| (family == Family::Postgres).then(|| column.native.clone()))
                .collect(),
            kinds: columns.iter().map(|(_, column)| column.kind.clone()).collect(),
            names: columns.iter().map(|(_, column)| column.name.clone()).collect(),
            batch_rows: (BATCH_PARAMETERS / columns.len().max(1)).clamp(1, BATCH_ROWS),
        }
    }

    /// The values of a row as the columns of the target take them. SQLite keeps each value with its own type, whatever
    /// its column declares: a copy from SQLite into SQLite keeps it too.
    fn convert(&self, values: Vec<Value>, source: Family) -> Result<Vec<Value>, CopyError> {
        if source == Family::Sqlite && self.family == Family::Sqlite {
            return Ok(values);
        }

        values
            .into_iter()
            .zip(self.kinds.iter().zip(&self.names))
            .map(|(value, (kind, name))| {
                convert(value, kind, source, self.family).ok_or_else(|| {
                    CopyError::Failed(format!(
                        "The column {name} holds bytes that are not text, which its type in the target can't take"
                    ))
                })
            })
            .collect()
    }

    async fn insert(&self, target: &mut Database, rows: Vec<Vec<Value>>) -> Result<u64, sqlx::Error> {
        let count = rows.len() as u64;
        let mut sql = String::with_capacity(self.prefix.len() + rows.len() * self.casts.len() * 8);
        let mut parameter = 0;

        sql.push_str(&self.prefix);

        for (index, _) in rows.iter().enumerate() {
            if index > 0 {
                sql.push_str(", ");
            }

            sql.push('(');

            for (position, cast) in self.casts.iter().enumerate() {
                if position > 0 {
                    sql.push_str(", ");
                }

                parameter += 1;

                match cast {
                    Some(native) => sql.push_str(&format!("cast(${parameter} as {native})")),
                    None => sql.push('?'),
                }
            }

            sql.push(')');
        }

        let sql = sqlx::AssertSqlSafe(sql);
        let values = rows.into_iter().flatten();

        macro_rules! run {
            ($connection:expr) => {{
                let mut query = sqlx::query(sql);

                for value in values {
                    query = match value {
                        Value::Null => query.bind(None::<String>),
                        Value::Bool(value) => query.bind(value),
                        Value::Int(value) => query.bind(value),
                        Value::Float(value) => query.bind(value),
                        Value::Text(value) => query.bind(value),
                        Value::Bytes(value) => query.bind(value),
                    };
                }

                query.execute($connection).await?;
            }};
        }

        match target {
            Database::Mysql { connection, .. } => run!(&mut *connection),
            Database::Postgres(connection) => run!(&mut *connection),
            Database::Sqlite(connection) => run!(&mut *connection),
        }

        Ok(count)
    }
}

/// A value of the source as the target column takes it; `None` for bytes that are not text, in a column of another kind.
fn convert(value: Value, kind: &Kind, source: Family, target: Family) -> Option<Value> {
    let truthy = |text: &str| match text.trim().to_lowercase().as_str() {
        "1" | "t" | "true" | "y" | "yes" | "on" => Some(true),
        "0" | "f" | "false" | "n" | "no" | "off" => Some(false),
        _ => None,
    };

    let value = match (value, kind) {
        (Value::Null, _) => return Some(Value::Null),
        (Value::Int(number), Kind::Boolean) => Value::Bool(number != 0),
        (Value::Text(text), Kind::Boolean) => truthy(&text).map_or(Value::Text(text), Value::Bool),
        (Value::Bool(value), kind) if *kind != Kind::Boolean => Value::Int(i64::from(value)),
        (Value::Text(text), Kind::Binary) => Value::Bytes(text.into_bytes()),
        // A SQLite column that holds blobs may hold numbers too.
        (Value::Int(number), Kind::Binary) => Value::Bytes(number.to_string().into_bytes()),
        (Value::Float(number), Kind::Binary) => Value::Bytes(number.to_string().into_bytes()),
        (Value::Bytes(bytes), kind) if !matches!(kind, Kind::Binary | Kind::Geometry | Kind::Bits(_) | Kind::Other) => {
            Value::Text(String::from_utf8(bytes).ok()?)
        }
        // MySQL's zero dates exist nowhere else.
        (Value::Text(text), Kind::Date | Kind::DateTime | Kind::TimestampTz)
            if source == Family::Mysql && target != Family::Mysql && text.starts_with("0000-00-00") =>
        {
            Value::Null
        }
        (Value::Int(number), kind) if is_textual(kind) => Value::Text(number.to_string()),
        (Value::Float(number), kind) if is_textual(kind) => Value::Text(number.to_string()),
        (value, _) => value,
    };

    // Only PostgreSQL has booleans: the others store 1 and 0.
    Some(match value {
        Value::Bool(value) if target != Family::Postgres => Value::Int(i64::from(value)),
        value => value,
    })
}

fn is_textual(kind: &Kind) -> bool {
    !matches!(
        kind,
        Kind::Boolean
            | Kind::SmallInt
            | Kind::Integer
            | Kind::BigInt
            | Kind::UnsignedBigInt
            | Kind::Decimal(_)
            | Kind::Float
            | Kind::Double
            | Kind::Binary
            | Kind::Geometry
            | Kind::Bits(_)
    )
}

/// Make the sequence of each auto-increment column of a PostgreSQL table follow its copied rows; MySQL and SQLite
/// follow them by themselves.
pub async fn follow_sequences(target: &mut Database, table: &TableSchema) -> Result<(), sqlx::Error> {
    let Database::Postgres(connection) = target else {
        return Ok(());
    };

    for column in table.columns.iter().filter(|column| column.auto_increment) {
        let name = quote(Family::Postgres, &column.name);
        let sql = sqlx::AssertSqlSafe(format!(
            "select setval(pg_get_serial_sequence($1, $2), coalesce(max({name}), 0) + 1, false) from {}",
            quote(Family::Postgres, &table.name)
        ));

        sqlx::query(sql)
            .bind(quote(Family::Postgres, &table.name))
            .bind(&column.name)
            .execute(&mut *connection)
            .await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_take_the_type_of_the_target_column() {
        let mysql_to_postgres = |value, kind| convert(value, &kind, Family::Mysql, Family::Postgres).unwrap();

        assert_eq!(mysql_to_postgres(Value::Int(1), Kind::Boolean), Value::Bool(true));
        assert_eq!(
            mysql_to_postgres(Value::Text("0000-00-00 00:00:00".into()), Kind::DateTime),
            Value::Null
        );
        assert_eq!(mysql_to_postgres(Value::Int(5), Kind::Json), Value::Text("5".into()));
        assert_eq!(
            convert(Value::Bool(true), &Kind::Boolean, Family::Postgres, Family::Sqlite),
            Some(Value::Int(1))
        );
        assert_eq!(
            convert(
                Value::Bytes(b"abc".to_vec()),
                &Kind::Text,
                Family::Sqlite,
                Family::Postgres
            ),
            Some(Value::Text("abc".into()))
        );
        assert_eq!(
            convert(
                Value::Bytes(vec![0x89, 0x50]),
                &Kind::Text,
                Family::Sqlite,
                Family::Postgres
            ),
            None
        );
    }
}
