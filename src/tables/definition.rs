//! The statement that creates a table, as the user would run it to make the same table again.

use std::collections::HashSet;

use laravel::db::sqlx::{self, Row};

use crate::cloning::connection::{Database, quote};
use crate::cloning::ddl::{Dialects, TableExtras};
use crate::cloning::schema::{Family, TableSchema};
use crate::tables::{Browser, TableError};

/// The definition of the table with its indexes. MySQL and SQLite keep it as written; PostgreSQL keeps none, so it is
/// written from the schema, as a cloning writes it into another PostgreSQL database.
pub async fn definition(browser: &mut Browser, table: &str) -> Result<String, TableError> {
    let table = browser.table(table)?.clone();

    match &mut browser.database {
        Database::Mysql { connection, .. } => {
            let row = sqlx::query(sqlx::AssertSqlSafe(format!(
                "show create table {}",
                quote(Family::Mysql, &table.name)
            )))
            .fetch_one(connection)
            .await?;

            Ok(format!("{};", row.try_get::<String, _>(1)?))
        }
        Database::Sqlite(connection) => {
            let statements: Vec<String> = sqlx::query_scalar(
                "select sql from sqlite_master where tbl_name = ? and sql is not null \
                 order by type = 'table' desc, name",
            )
            .bind(&table.name)
            .fetch_all(connection)
            .await?;

            Ok(statements
                .iter()
                .map(|statement| format!("{};", statement.trim_end_matches(';')))
                .collect::<Vec<_>>()
                .join("\n\n"))
        }
        Database::Postgres(_) => Ok(postgres(&table)),
    }
}

fn postgres(table: &TableSchema) -> String {
    let dialects = Dialects {
        source: Family::Postgres,
        target: Family::Postgres,
        target_is_mariadb: false,
        target_takes_text_defaults: true,
    };
    let extras = TableExtras {
        generated: table
            .columns
            .iter()
            .filter_map(|column| Some((column.name.clone(), column.generated.as_ref()?.expression.clone())))
            .collect(),
        checks: table
            .checks
            .iter()
            .map(|check| (check.name.clone(), check.expression.clone()))
            .collect(),
    };
    let foreign_keys: Vec<_> = table.foreign_keys.iter().collect();
    let create = indent(&dialects.create_table(table, &foreign_keys, &extras));
    // The table is written for its own engine, which takes all its indexes.
    let indexes = dialects
        .create_indexes(table, &mut HashSet::new())
        .into_iter()
        .filter_map(Result::ok);

    std::iter::once(create)
        .chain(indexes)
        .map(|statement| format!("{statement};"))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// A `create table` written on one line, with each of its columns and constraints on a line of its own.
fn indent(statement: &str) -> String {
    let Some(open) = statement.find('(') else {
        return statement.to_owned();
    };
    let body = &statement[open + 1..statement.rfind(')').unwrap_or(statement.len())];
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut depth = 0;
    let mut quote: Option<char> = None;

    for character in body.chars() {
        match (quote, character) {
            (Some(open), _) if character == open => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(character),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(std::mem::take(&mut part).trim().to_owned());

                continue;
            }
            _ => {}
        }

        part.push(character);
    }

    parts.push(part.trim().to_owned());

    format!("{} (\n    {}\n)", statement[..open].trim_end(), parts.join(",\n    "))
}

#[cfg(test)]
mod tests {
    use super::indent;

    #[test]
    fn each_column_comes_on_a_line_of_its_own() {
        assert_eq!(
            indent(
                "CREATE TABLE \"orders\" ( \"id\" bigint NOT NULL, \"total\" numeric(10, 2), \"note\" text DEFAULT 'a, b' )"
            ),
            "CREATE TABLE \"orders\" (\n    \"id\" bigint NOT NULL,\n    \"total\" numeric(10, 2),\n    \"note\" text DEFAULT 'a, b'\n)"
        );
    }
}
