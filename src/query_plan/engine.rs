//! The plan of a query asked to its engine, without running the query: EXPLAIN QUERY PLAN for SQLite, the JSON plan and
//! the EXPLAIN table for MySQL and MariaDB, the JSON plan and the text plan for PostgreSQL. Each EXPLAIN runs in a
//! read-only transaction, always rolled back.

use std::collections::HashMap;

use laravel::db::sqlx;
use serde_json::{Value, json};

use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::statement::read_only_or_error;
use crate::cloning::connection::Database;
use crate::models::Driver;
use crate::query_plan::parsers::ExplainOutput;
use crate::query_plan::plan::Classic;
use crate::tables::rows::JsonRow;

/// The lines of a plan read at most.
const MAX_LINES: usize = 10_000;

pub async fn explain(database: &mut Database, query: &BoundQuery) -> Result<ExplainOutput, sqlx::Error> {
    let driver = database.driver();
    let mut output = match driver {
        Driver::Sqlite => {
            let rows = lines(database, &query.within("EXPLAIN QUERY PLAN ", "")).await?;

            ExplainOutput {
                classic: table(
                    &rows,
                    Some(vec!["id".to_owned(), "parent".to_owned(), "detail".to_owned()]),
                ),
                raw: Value::Array(rows.into_iter().map(Value::Object).collect()),
                ..ExplainOutput::default()
            }
        }
        Driver::Mysql | Driver::Mariadb => {
            let plan = lines(database, &query.within("EXPLAIN FORMAT=JSON ", "")).await?;
            // MySQL shows the EXPLAIN table only when asked, when explain_format is TREE; MariaDB knows no such option.
            let classic = if driver == Driver::Mariadb {
                "EXPLAIN "
            } else {
                "EXPLAIN FORMAT=TRADITIONAL "
            };
            let rows = lines(database, &query.within(classic, "")).await?;

            ExplainOutput {
                raw: first_value(&plan),
                classic: table(&rows, None),
                ..ExplainOutput::default()
            }
        }
        Driver::Pgsql => {
            let raw = first_value(&lines(database, &query.within("EXPLAIN (FORMAT JSON) ", "")).await?);
            let text: Vec<String> = lines(database, &query.within("EXPLAIN ", ""))
                .await?
                .iter()
                .filter_map(|row| row.values().next().and_then(Value::as_str).map(str::to_owned))
                .collect();
            let table_rows = estimated_table_rows(database, &raw).await?;

            ExplainOutput {
                raw,
                classic: Classic {
                    columns: None,
                    rows: None,
                    text: Some(text.join("\n")),
                },
                table_rows,
                ..ExplainOutput::default()
            }
        }
    };

    output.version = version(database).await?;

    Ok(output)
}

async fn lines(database: &mut Database, query: &BoundQuery) -> Result<Vec<JsonRow>, sqlx::Error> {
    Ok(read_only_or_error(database, query, MAX_LINES).await?.rows)
}

/// The JSON of the plan out of the single cell the engine gives it in, as text or as JSON.
fn first_value(rows: &[JsonRow]) -> Value {
    match rows.first().and_then(|row| row.values().next()) {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

/// The rows as a table, its columns those given, or else those of the first row.
fn table(rows: &[JsonRow], columns: Option<Vec<String>>) -> Classic {
    let columns = columns.unwrap_or_else(|| {
        rows.first()
            .map(|row| row.keys().cloned().collect())
            .unwrap_or_default()
    });

    Classic {
        rows: Some(
            rows.iter()
                .map(|row| {
                    columns
                        .iter()
                        .map(|column| row.get(column).cloned().unwrap_or(Value::Null))
                        .collect()
                })
                .collect(),
        ),
        columns: Some(columns),
        text: None,
    }
}

async fn version(database: &mut Database) -> Result<String, sqlx::Error> {
    let sql = match database.driver() {
        Driver::Sqlite => "select sqlite_version() as version",
        Driver::Pgsql => "select current_setting('server_version') as version",
        Driver::Mysql | Driver::Mariadb => "select version() as version",
    };
    let query = BoundQuery::new(sql, None).expect("the query has no parameter");
    let rows = lines(database, &query).await?;

    Ok(rows
        .first()
        .and_then(|row| row.get("version"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

/// The rows of each table the plan reads, estimated by the statistics of PostgreSQL: its JSON plan only gives the rows
/// kept after the filter. The tables are found as the query found them, through the search path; those never
/// analysed (negative reltuples) are left out.
async fn estimated_table_rows(database: &mut Database, plan: &Value) -> Result<HashMap<String, i64>, sqlx::Error> {
    let mut tables: Vec<String> = Vec::new();

    relation_names(plan, &mut tables);

    if tables.is_empty() {
        return Ok(HashMap::new());
    }

    let query = BoundQuery::new(
        "select t.name, cast(c.reltuples as bigint) as estimate \
         from json_array_elements_text(cast(:tables as json)) as t(name) \
         join pg_class c on c.oid = to_regclass(quote_ident(t.name))",
        Some(&json!({ "tables": serde_json::to_string(&tables).unwrap_or_default() })),
    )
    .expect("the query binds its tables");

    Ok(lines(database, &query)
        .await?
        .iter()
        .filter_map(|row| {
            let name = row.get("name")?.as_str()?.to_owned();
            let estimate = row.get("estimate")?.as_i64()?;

            (estimate >= 0).then_some((name, estimate))
        })
        .collect())
}

fn relation_names(value: &Value, tables: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                match value {
                    Value::String(name) if key == "Relation Name" && !tables.contains(name) => {
                        tables.push(name.clone())
                    }
                    _ => relation_names(value, tables),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| relation_names(item, tables)),
        _ => {}
    }
}
