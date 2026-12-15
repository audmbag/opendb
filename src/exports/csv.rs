//! The CSV files of an export: one per table whose data is exported, with `schema.sql` for the tables whose schema is,
//! a CSV holding no schema; or one for the rows of a query.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use laravel::db::sqlx;
use laravel::stream::TryStreamExt;

use crate::ai::artifacts::{SelectQuery, csv_line, csv_row};
use crate::cloning::connection::{Database, quote};
use crate::cloning::copy::{Value, decode, read_as, select_expression};
use crate::cloning::schema::{DatabaseSchema, TableSchema};
use crate::exports::sql::{self, Output, order_by};
use crate::exports::{CHUNK_ROWS, ExportError, Selected, file_safe};

const SCHEMA_FILE: &str = "schema.sql";

pub(super) async fn write_tables(
    database: &mut Database,
    schema: &DatabaseSchema,
    selected: &[Selected<'_>],
    directory: &Path,
    header: &str,
) -> Result<Vec<PathBuf>, ExportError> {
    let mut files = Vec::new();
    let mut names = HashSet::from([SCHEMA_FILE.to_owned()]);

    if selected.iter().any(|table| table.parts.schema) {
        let path = directory.join(SCHEMA_FILE);

        sql::write(database, schema, selected, &path, header, false).await?;
        files.push(path);
    }

    for table in selected.iter().filter(|table| table.parts.data) {
        let path = directory.join(unique_name(&table.table.name, &mut names));

        write_table(database, table.table, &path).await?;
        files.push(path);
    }

    Ok(files)
}

/// A name for the file of the table, safe and unique in the archive.
fn unique_name(table: &str, names: &mut HashSet<String>) -> String {
    let base = file_safe(table, "table");
    let mut name = format!("{base}.csv");
    let mut suffix = 2;

    while names.contains(&name) {
        name = format!("{base}_{suffix}.csv");
        suffix += 1;
    }

    names.insert(name.clone());

    name
}

/// The rows of the table as the grid shows them, every column on the first line.
async fn write_table(database: &mut Database, table: &TableSchema, path: &Path) -> Result<(), ExportError> {
    let family = database.family();
    let mut output = Output::create(path).await?;

    output
        .write(&csv_line(table.columns.iter().map(|column| column.name.as_str())))
        .await?;

    if table.columns.is_empty() {
        return output.finish().await;
    }

    let expressions: Vec<String> = table
        .columns
        .iter()
        .map(|column| select_expression(family, column))
        .collect();
    let reads: Vec<_> = table
        .columns
        .iter()
        .map(|column| read_as(family, &column.kind))
        .collect();
    let select = sqlx::AssertSqlSafe(format!(
        "select {} from {}{}",
        expressions.join(", "),
        quote(family, &table.name),
        order_by(family, table),
    ));

    macro_rules! stream {
        ($connection:expr) => {{
            let mut rows = sqlx::query(select).fetch($connection);

            while let Some(row) = rows.try_next().await? {
                let cells = reads
                    .iter()
                    .enumerate()
                    .map(|(index, read)| decode(&row, index, *read).map(|value| cell(&value)))
                    .collect::<Result<Vec<_>, sqlx::Error>>()?;

                output.write(&csv_line(cells.iter().map(String::as_str))).await?;
            }
        }};
    }

    match database {
        Database::Mysql { connection, .. } => stream!(&mut *connection),
        Database::Postgres(connection) => stream!(&mut *connection),
        Database::Sqlite(connection) => stream!(&mut *connection),
    }

    output.finish().await
}

/// A value as a cell: empty for NULL, and bytes in hexadecimal after `\x`, as PostgreSQL writes them.
fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) => value.to_string(),
        Value::Text(text) => text.clone(),
        Value::Bytes(bytes) => {
            let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();

            format!("\\x{hex}")
        }
    }
}

/// Write the rows of the query, its columns on the first line, and give the number of rows written.
pub(super) async fn write_query(database: &mut Database, query: &SelectQuery, path: &Path) -> Result<u64, ExportError> {
    let columns = query
        .columns(database)
        .await
        .map_err(|error| ExportError::Text(error.english()))?;
    let mut output = Output::create(path).await?;
    let mut written = 0;

    output.write(&csv_line(columns.iter().map(String::as_str))).await?;

    loop {
        let rows = query
            .rows(database, CHUNK_ROWS, written, None)
            .await
            .map_err(|error| ExportError::Text(error.english()))?;

        for row in &rows {
            output.write(&csv_row(&columns, row)).await?;
        }

        written += rows.len();

        if rows.len() < CHUNK_ROWS {
            break;
        }
    }

    output.finish().await?;

    Ok(written as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_table_has_a_file_of_its_own() {
        let mut names = HashSet::from([SCHEMA_FILE.to_owned()]);

        assert_eq!(unique_name("order items", &mut names), "order_items.csv");
        assert_eq!(unique_name("order/items", &mut names), "order_items_2.csv");
        assert_eq!(unique_name("schema", &mut names), "schema.csv");
    }
}
