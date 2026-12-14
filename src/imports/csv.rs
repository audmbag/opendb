//! The lines of a CSV file added to a table, each column of the file going to the table column it is mapped to. Every
//! line is kept, or none: the first refused line undoes the import. The file is read while its lines are added, a
//! batch ahead: its size never weighs on the memory of the server.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{file, message};
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::statement;
use crate::cloning::connection::{Database, quote};
use crate::cloning::schema::Family;

/// The lines of one INSERT, at most.
const CHUNK_ROWS: usize = 500;

/// The values of one INSERT, at most: SQLite takes 32,766, MySQL and PostgreSQL 65,535.
const CHUNK_VALUES: usize = 30_000;

/// The lines read ahead of those being added.
const BATCH_ROWS: usize = 500;

/// The values of each line of a file, a batch after the other, or why the file can no longer be read.
pub type Rows = mpsc::Receiver<Result<Vec<Vec<String>>, String>>;

/// How the file is read and its lines added.
#[derive(Clone, Copy, Debug)]
pub struct CsvOptions {
    pub delimiter: u8,
    /// Whether the first line names the columns, and is not added.
    pub header: bool,
    /// Whether an empty value is NULL rather than an empty text.
    pub empty_as_null: bool,
    /// Whether the rows of the table are deleted first.
    pub replace: bool,
}

#[derive(Debug, Serialize)]
pub struct CsvReport {
    pub inserted: u64,
    pub deleted: u64,
    /// How long the import took, in milliseconds.
    pub duration: u64,
}

/// Check that the mapping names columns of the table, given by their names, at least one, each once.
///
/// # Errors
///
/// The refusal, as a `{key, params}`.
pub fn check_mapping(columns: &[&str], mapping: &[Option<String>]) -> Result<(), String> {
    let mapped: Vec<&str> = mapping.iter().flatten().map(String::as_str).collect();
    let unknown: Vec<&str> = mapped.iter().copied().filter(|name| !columns.contains(name)).collect();

    if !unknown.is_empty() {
        return Err(message(
            "imports.errors.unknown_columns",
            json!({ "columns": unknown.join(", ") }),
        ));
    }

    if mapped.is_empty() {
        return Err(message("imports.errors.no_mapping", json!({})));
    }

    if mapped.iter().collect::<HashSet<_>>().len() != mapped.len() {
        return Err(message("imports.errors.duplicate_mapping", json!({})));
    }

    Ok(())
}

/// The values of the first line of the file, its header if it has one.
///
/// # Errors
///
/// When the file can't be read, as a `{key, params}`.
pub fn first_line(path: &Path, name: &str, options: CsvOptions) -> Result<Vec<String>, String> {
    file::with_reader(path, name, "csv", |reader| {
        let first = lines(
            reader,
            CsvOptions {
                header: false,
                ..options
            },
        )
        .next();

        first
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|error| described(&error, name))
    })
}

/// The mapping of a file whose beginning the page could not read, a compressed one: each column of the file goes to the
/// column of the table of the same name, case aside, or in the order of the table without a header line.
pub fn mapping_by_names(columns: &[&str], first: &[String], header: bool) -> Vec<Option<String>> {
    first
        .iter()
        .enumerate()
        .map(|(index, heading)| match header {
            true => columns
                .iter()
                .find(|column| column.eq_ignore_ascii_case(heading.trim()))
                .map(|column| (*column).to_owned()),
            false => columns.get(index).map(|column| (*column).to_owned()),
        })
        .collect()
}

/// The lines of the uploaded file, unpacked and read on a thread of its own, a batch ahead of those being added.
pub fn rows(path: PathBuf, name: String, options: CsvOptions) -> Rows {
    let (sender, rows) = mpsc::channel(1);

    tokio::task::spawn_blocking(move || {
        let read = file::with_reader(&path, &name, "csv", |reader| {
            let mut batch = Vec::with_capacity(BATCH_ROWS);

            for line in lines(reader, options) {
                batch.push(line.map_err(|error| described(&error, &name))?);

                if batch.len() == BATCH_ROWS && sender.blocking_send(Ok(std::mem::take(&mut batch))).is_err() {
                    return Ok(());
                }
            }

            if !batch.is_empty() {
                let _ = sender.blocking_send(Ok(batch));
            }

            Ok(())
        });

        if let Err(message) = read {
            let _ = sender.blocking_send(Err(message));
        }
    });

    rows
}

/// Why a line of the file can't be read, as a `{key, params}`: the errors of the unpacked file already are one.
fn described(error: &::csv::Error, name: &str) -> String {
    match error.kind() {
        ::csv::ErrorKind::Io(error) => error.to_string(),
        ::csv::ErrorKind::Utf8 { .. } => message("imports.errors.not_utf8", json!({ "file": name })),
        _ => message("imports.errors.unreadable", json!({ "file": name })),
    }
}

/// Add the lines of the file to the table in one transaction, after deleting its rows when asked to.
///
/// # Errors
///
/// When the database refuses lines, with their numbers in the file, or when the file can no longer be read, as a
/// `{key, params}`: nothing is kept.
pub async fn import(
    database: &mut Database,
    table: &str,
    mut rows: Rows,
    mapping: &[Option<String>],
    options: CsvOptions,
) -> Result<CsvReport, String> {
    let started = Instant::now();
    let family = database.family();
    let columns: Vec<(usize, &str)> = mapping
        .iter()
        .enumerate()
        .filter_map(|(index, column)| column.as_deref().map(|column| (index, column)))
        .collect();
    let chunk_rows = (CHUNK_VALUES / columns.len().max(1)).clamp(1, CHUNK_ROWS);
    let first_line: u64 = if options.header { 2 } else { 1 };

    database
        .execute(match family {
            Family::Mysql => "START TRANSACTION",
            Family::Postgres | Family::Sqlite => "BEGIN",
        })
        .await
        .map_err(|error| statement::error_message(&error))?;

    let imported = async {
        let deleted = match options.replace {
            true => statement::write(database, &delete_all(family, table))
                .await
                .map_err(|error| statement::error_message(&error))?,
            false => 0,
        };
        let mut inserted: u64 = 0;
        let mut chunk: Vec<Value> = Vec::with_capacity(chunk_rows * columns.len());
        let mut pending = 0;

        while let Some(batch) = rows.recv().await {
            for mut values in batch? {
                for (index, _) in &columns {
                    chunk.push(match values.get_mut(*index) {
                        Some(value) if !(options.empty_as_null && value.is_empty()) => {
                            Value::String(std::mem::take(value))
                        }
                        _ => Value::Null,
                    });
                }

                pending += 1;

                if pending == chunk_rows {
                    insert(
                        database,
                        table,
                        &columns,
                        std::mem::take(&mut chunk),
                        first_line + inserted,
                    )
                    .await?;
                    inserted += pending as u64;
                    pending = 0;
                }
            }
        }

        if pending > 0 {
            insert(database, table, &columns, chunk, first_line + inserted).await?;
            inserted += pending as u64;
        }

        Ok::<_, String>((inserted, deleted))
    }
    .await;

    let ended = database
        .execute(if imported.is_ok() { "COMMIT" } else { "ROLLBACK" })
        .await;
    let (inserted, deleted) = imported?;

    ended.map_err(|error| statement::error_message(&error))?;

    Ok(CsvReport {
        inserted,
        deleted,
        duration: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

fn delete_all(family: Family, table: &str) -> BoundQuery {
    BoundQuery::new(&format!("DELETE FROM {}", quote(family, table)), None).expect("the statement has no placeholder")
}

/// Insert the lines, numbered from `first_line` in the file.
async fn insert(
    database: &mut Database,
    table: &str,
    columns: &[(usize, &str)],
    values: Vec<Value>,
    first_line: u64,
) -> Result<(), String> {
    let family = database.family();
    let rows = values.len() / columns.len();
    let row = format!("({})", vec!["?"; columns.len()].join(", "));
    let sql = format!(
        "INSERT INTO {} ({}) VALUES {}",
        quote(family, table),
        columns
            .iter()
            .map(|(_, column)| quote(family, column))
            .collect::<Vec<_>>()
            .join(", "),
        vec![row; rows].join(", "),
    );
    let query = BoundQuery::new(&sql, Some(&Value::Array(values))).expect("the placeholders are the values given");

    statement::write(database, &query).await.map(|_| ()).map_err(|error| {
        message(
            "imports.errors.rows_refused",
            json!({
                "first": first_line,
                "last": first_line + rows as u64 - 1,
                "error": statement::error_message(&error),
            }),
        )
    })
}

/// The values of each line of the file, the header line left out. A value in quotes keeps its delimiters and line
/// breaks, and a quote is doubled inside it.
fn lines(reader: impl Read, options: CsvOptions) -> impl Iterator<Item = Result<Vec<String>, ::csv::Error>> {
    ::csv::ReaderBuilder::new()
        .delimiter(options.delimiter)
        .has_headers(options.header)
        .flexible(true)
        .from_reader(reader)
        .into_records()
        .map(|record| record.map(|record| record.iter().map(str::to_owned).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(delimiter: u8, header: bool) -> CsvOptions {
        CsvOptions {
            delimiter,
            header,
            empty_as_null: true,
            replace: false,
        }
    }

    #[test]
    fn the_lines_keep_quoted_values_whole() {
        let content = "id;note\n1;\"a; \"\"b\"\"\nc\"\n\n2;\n3\n";

        assert_eq!(
            lines(content.as_bytes(), options(b';', true))
                .collect::<Result<Vec<_>, _>>()
                .expect("read"),
            vec![
                vec!["1".to_owned(), "a; \"b\"\nc".to_owned()],
                vec!["2".to_owned(), String::new()],
                vec!["3".to_owned()],
            ]
        );
        assert_eq!(lines("a,b\n".as_bytes(), options(b',', false)).count(), 1);
    }

    #[test]
    fn a_file_without_mapping_goes_to_the_columns_of_its_headings() {
        let columns = ["id", "name"];
        let line = |values: &[&str]| -> Vec<String> { values.iter().map(|value| (*value).to_owned()).collect() };

        assert_eq!(
            mapping_by_names(&columns, &line(&["Name", "age", " ID"]), true),
            vec![Some("name".to_owned()), None, Some("id".to_owned())]
        );
        assert_eq!(
            mapping_by_names(&columns, &line(&["1", "Ada", "36"]), false),
            vec![Some("id".to_owned()), Some("name".to_owned()), None]
        );
    }

    #[test]
    fn the_mapping_names_each_column_of_the_table_once() {
        let table = ["id", "name"];
        let mapping = |columns: &[Option<&str>]| -> Vec<Option<String>> {
            columns.iter().map(|column| column.map(str::to_owned)).collect()
        };

        assert!(check_mapping(&table, &mapping(&[Some("id"), None, Some("name")])).is_ok());
        assert!(
            check_mapping(&table, &mapping(&[Some("id"), Some("age")]))
                .is_err_and(|error| error.contains("unknown_columns") && error.contains("age"))
        );
        assert!(check_mapping(&table, &mapping(&[None, None])).is_err_and(|error| error.contains("no_mapping")));
        assert!(
            check_mapping(&table, &mapping(&[Some("id"), Some("id")]))
                .is_err_and(|error| error.contains("duplicate_mapping"))
        );
    }
}
