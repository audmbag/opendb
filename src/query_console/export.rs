//! Every row of a SELECT of the editor, beyond the thousand a run shows, written as CSV or JSON while the database sends
//! them: never all in memory.

use laravel::db::sqlx::{self, Row};
use laravel::stream::BoxStream;
use laravel::stream::{Stream, StreamExt, TryStreamExt, try_stream};
use serde_json::Value as Json;

use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::statement;
use crate::cloning::connection::Database;

/// The rows written in each chunk sent to the browser.
const ROWS_PER_CHUNK: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultFormat {
    Csv,
    Json,
}

impl ResultFormat {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "csv" => Some(Self::Csv),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Csv => "text/csv; charset=UTF-8",
            Self::Json => "application/json; charset=UTF-8",
        }
    }
}

/// The file, written as the rows of the query arrive. The connection is closed once the last row is written.
pub fn rows(
    mut database: Database,
    query: BoundQuery,
    columns: Vec<String>,
    format: ResultFormat,
) -> impl Stream<Item = Result<String, sqlx::Error>> + Send + 'static {
    try_stream! {
        let mut writer = Writer::new(format, columns);

        yield writer.start();

        let mut rows = values(&mut database, &query);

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

/// The values of each row of the query, as the database sends them.
fn values<'a>(database: &'a mut Database, query: &BoundQuery) -> BoxStream<'a, Result<Vec<Json>, sqlx::Error>> {
    fn row_values<R: Row>(
        row: &R,
        value: impl Fn(&R, usize) -> Result<Json, sqlx::Error>,
    ) -> Result<Vec<Json>, sqlx::Error> {
        (0..row.len()).map(|index| value(row, index)).collect()
    }

    match database {
        Database::Postgres(connection) => {
            let sql = query.sql_with(|position| super::run::postgres_literal(&query.values[position - 1]));

            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .fetch(&mut *connection)
                .and_then(|row| async move { row_values(&row, super::run::postgres_value) })
                .boxed()
        }
        Database::Mysql { connection, .. } => {
            let mut bound = sqlx::query(sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned())));

            for value in &query.values {
                bound = bound.bind(value.as_str().map(str::to_owned));
            }

            bound
                .fetch(&mut *connection)
                .and_then(|row| async move { row_values(&row, statement::mysql_value) })
                .boxed()
        }
        Database::Sqlite(connection) => {
            let mut bound = sqlx::query(sqlx::AssertSqlSafe(query.sql_with(|_| "?".to_owned())));

            for value in &query.values {
                bound = bound.bind(value.as_str().map(str::to_owned));
            }

            bound
                .fetch(&mut *connection)
                .and_then(|row| async move { row_values(&row, statement::sqlite_value) })
                .boxed()
        }
    }
}

/// Writes the rows in the chosen format, a chunk every [`ROWS_PER_CHUNK`] rows.
pub(crate) struct Writer {
    format: ResultFormat,
    columns: Vec<String>,
    buffer: String,
    buffered: usize,
    written: usize,
}

impl Writer {
    pub(crate) fn new(format: ResultFormat, columns: Vec<String>) -> Self {
        Self {
            format,
            columns,
            buffer: String::new(),
            buffered: 0,
            written: 0,
        }
    }

    pub(crate) fn start(&self) -> String {
        match self.format {
            ResultFormat::Csv => csv_line(self.columns.iter().map(String::as_str)),
            ResultFormat::Json => "[".to_owned(),
        }
    }

    pub(crate) fn row(&mut self, values: &[Json]) -> Option<String> {
        match self.format {
            ResultFormat::Csv => {
                let cells: Vec<String> = values.iter().map(csv_cell).collect();

                self.buffer.push_str(&csv_line(cells.iter().map(String::as_str)));
            }
            // An object per row, its keys in the order of the columns: two columns of the same name both show.
            ResultFormat::Json => {
                self.buffer.push_str(if self.written == 0 { "\n  {" } else { ",\n  {" });

                for (index, (column, value)) in self.columns.iter().zip(values).enumerate() {
                    if index > 0 {
                        self.buffer.push(',');
                    }

                    self.buffer.push_str(&Json::String(column.clone()).to_string());
                    self.buffer.push(':');
                    self.buffer.push_str(&value.to_string());
                }

                self.buffer.push('}');
            }
        }

        self.written += 1;
        self.buffered += 1;

        (self.buffered == ROWS_PER_CHUNK).then(|| {
            self.buffered = 0;

            std::mem::take(&mut self.buffer)
        })
    }

    pub(crate) fn end(&mut self) -> String {
        let mut rest = std::mem::take(&mut self.buffer);

        if self.format == ResultFormat::Json {
            rest.push_str(if self.written == 0 { "]" } else { "\n]" });
        }

        rest
    }
}

fn csv_cell(value: &Json) -> String {
    match value {
        Json::Null => String::new(),
        Json::Bool(true) => "1".to_owned(),
        Json::Bool(false) => "0".to_owned(),
        Json::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A line of CSV: a cell holding a comma, a quote, a line break or a space is quoted, its quotes doubled.
fn csv_line<'a>(cells: impl Iterator<Item = &'a str>) -> String {
    let cells: Vec<String> = cells
        .map(|cell| {
            if cell.contains([',', '"', '\n', '\r', '\t', ' ']) {
                format!("\"{}\"", cell.replace('"', "\"\""))
            } else {
                cell.to_owned()
            }
        })
        .collect();

    format!("{}\n", cells.join(","))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rows_are_written_as_csv_and_json() {
        let mut csv = Writer::new(ResultFormat::Csv, vec!["id".into(), "note".into()]);

        assert_eq!(csv.start(), "id,note\n");
        assert_eq!(csv.row(&[json!(1), json!("a, \"b\"")]), None);
        assert_eq!(csv.end(), "1,\"a, \"\"b\"\"\"\n");

        let mut rows = Writer::new(ResultFormat::Json, vec!["id".into(), "id".into()]);

        assert_eq!(rows.start(), "[");
        rows.row(&[json!(1), json!(null)]);
        assert_eq!(rows.end(), "\n  {\"id\":1,\"id\":null}\n]");

        let mut empty = Writer::new(ResultFormat::Json, vec![]);

        assert_eq!(empty.end(), "]");
    }
}
