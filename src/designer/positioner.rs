//! The statements giving the columns of a table another order, each column kept as it is.
//!
//! MySQL and MariaDB move a column in place, from the definition they give of it. SQLite cannot: the table is created
//! again from the statement it was created with, its columns in the new order, then its rows, indexes and triggers
//! copied back. PostgreSQL keeps its columns in the order they were added and has no way to change it.

use std::collections::HashMap;
use std::sync::LazyLock;

use laravel::db::{AnyConnection, Driver as Engine};
use regex::Regex;
use serde_json::json;

use crate::cloning::connection::quote;
use crate::cloning::schema::Family;
use crate::designer::builder::Phase;
use crate::designer::runner::{self, Refused, Target};
use crate::designer::{DesignError, sqlite_definition};

/// The statements that would move the column after `after`, or first: none when it is already there.
///
/// # Errors
///
/// When the engine cannot move a column, a column is missing, or the database refuses a statement.
pub async fn preview_move(
    connection: &AnyConnection,
    table: &str,
    column: &str,
    after: Option<&str>,
) -> Result<Vec<String>, DesignError> {
    match phase(connection, table, column, after).await? {
        Some(phase) => runner::preview(connection, vec![phase]).await,
        None => Ok(Vec::new()),
    }
}

/// Move the column, and give the statements that ran.
///
/// # Errors
///
/// When the engine cannot move a column, a column is missing, or the database refuses a statement.
pub async fn move_column(
    connection: &AnyConnection,
    table: &str,
    column: &str,
    after: Option<&str>,
) -> Result<Vec<String>, DesignError> {
    match phase(connection, table, column, after).await? {
        Some(phase) => runner::apply(connection, vec![phase]).await,
        None => Ok(Vec::new()),
    }
}

/// The phase moving the column, none when it is already there.
async fn phase(
    connection: &AnyConnection,
    table: &str,
    column: &str,
    after: Option<&str>,
) -> Result<Option<Phase>, DesignError> {
    if connection.driver() == Engine::Postgres {
        return Err(DesignError::refused("tables.errors.column_move_unsupported", json!({})));
    }

    let columns: Vec<String> = connection
        .schema()
        .columns(table)
        .await
        .map_err(|error| DesignError::of_statement("", &error))?
        .into_iter()
        .map(|column| column.name)
        .collect();

    for name in std::iter::once(column).chain(after) {
        if !columns.iter().any(|existing| existing == name) {
            return Err(DesignError::refused(
                "tables.errors.unknown_column",
                json!({ "column": name, "table": table }),
            ));
        }
    }

    let order = reorder(&columns, column, after);

    if order == columns {
        return Ok(None);
    }

    if connection.driver() == Engine::Sqlite {
        return Ok(Some(Phase::SqliteRebuild {
            table: table.to_owned(),
            order: Some(order),
            dropped_foreign_keys: Vec::new(),
        }));
    }

    let definitions = mysql_definitions(&mut Target::Connection(connection), table)
        .await
        .map_err(|error| DesignError::of_statement("", &error))?;
    let definition = definitions
        .get(column)
        .ok_or_else(|| DesignError::refused("tables.errors.column_move_unreadable", json!({})))?;

    Ok(Some(Phase::Statements(vec![mysql_move(
        table, column, definition, after,
    )])))
}

/// The columns of the table once the column is moved after `after`, or first.
fn reorder(columns: &[String], column: &str, after: Option<&str>) -> Vec<String> {
    if Some(column) == after {
        return columns.to_vec();
    }

    let mut others: Vec<String> = columns.iter().filter(|name| *name != column).cloned().collect();
    let position = after.map_or(0, |after| {
        others
            .iter()
            .position(|name| name == after)
            .map_or(others.len(), |index| index + 1)
    });

    others.insert(position, column.to_owned());

    others
}

/// The fewest moves turning one order into the other: the longest run of columns already in the right order stays,
/// each other column goes after the one it follows in the new order, from the first to the last.
pub fn moves(from: &[String], to: &[String]) -> Vec<(String, Option<String>)> {
    let positions: Vec<usize> = to
        .iter()
        .map(|column| from.iter().position(|name| name == column).unwrap_or(0))
        .collect();
    let staying = longest_increasing_run(&positions);

    to.iter()
        .enumerate()
        .filter(|(index, _)| !staying.contains(index))
        .map(|(index, column)| {
            (
                column.clone(),
                index.checked_sub(1).map(|previous| to[previous].clone()),
            )
        })
        .collect()
}

/// The indexes of the longest strictly increasing run of the values.
fn longest_increasing_run(values: &[usize]) -> Vec<usize> {
    let count = values.len();
    let mut lengths = vec![1usize; count];
    let mut previous: Vec<Option<usize>> = vec![None; count];

    for index in 0..count {
        for before in 0..index {
            if values[before] < values[index] && lengths[index] < lengths[before] + 1 {
                lengths[index] = lengths[before] + 1;
                previous[index] = Some(before);
            }
        }
    }

    let longest = lengths.iter().copied().max().unwrap_or(0);
    let mut cursor = lengths
        .iter()
        .position(|length| *length == longest)
        .filter(|_| count > 0);
    let mut run = Vec::new();

    while let Some(index) = cursor {
        run.push(index);
        cursor = previous[index];
    }

    run.reverse();

    run
}

static MYSQL_COLUMN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*`((?:[^`]|``)+)`\s(.*?),?$").expect("the pattern of a MySQL column is valid"));

/// The definition of each column of a MySQL table, word for word as MySQL gives it, by the name of the column.
///
/// # Errors
///
/// When the database does not answer.
pub async fn mysql_definitions(target: &mut Target<'_, '_>, table: &str) -> laravel::Result<HashMap<String, String>> {
    let sql = format!("show create table {}", quote(Family::Mysql, table));
    let rows = match target {
        Target::Connection(connection) => connection.query(laravel::db::sqlx::AssertSqlSafe(sql)).select().await?,
        Target::Transaction(transaction) => {
            transaction
                .query(laravel::db::sqlx::AssertSqlSafe(sql))
                .select()
                .await?
        }
    };
    let create: String = match rows.first() {
        Some(row) => row.try_get(1)?,
        None => String::new(),
    };

    Ok(create
        .lines()
        .filter_map(|line| MYSQL_COLUMN.captures(line))
        .map(|captures| (captures[1].replace("``", "`"), captures[2].to_owned()))
        .collect())
}

/// MODIFY COLUMN with the definition MySQL gives of the column, so that nothing but its place changes.
pub fn mysql_move(table: &str, column: &str, definition: &str, after: Option<&str>) -> String {
    let position = after.map_or_else(
        || "first".to_owned(),
        |after| format!("after {}", quote(Family::Mysql, after)),
    );

    format!(
        "alter table {} modify column {} {definition} {position}",
        quote(Family::Mysql, table),
        quote(Family::Mysql, column)
    )
}

/// The steps SQLite gives to change a table it cannot alter: a copy with the new structure takes its place, then its
/// indexes and triggers, dropped with it, are created again. The renaming leaves the views alone, the legacy way, or
/// it would refuse the views reading the table while it is missing. `order` keeps the columns where they are when
/// none is given.
///
/// # Errors
///
/// When the definition of the table cannot be read, or the database does not answer.
pub async fn sqlite_rebuild(
    target: &mut Target<'_, '_>,
    table: &str,
    order: Option<&[String]>,
    dropped_foreign_keys: &[Vec<String>],
) -> laravel::Result<Vec<String>> {
    let quote = |name: &str| quote(Family::Sqlite, name);
    let refused = |error: DesignError| match error {
        DesignError::Failed { statement, message } => laravel::Error::from(Refused { statement, message }),
        _ => laravel::Error::msg("the definition of the table cannot be read"),
    };
    let create: String = target
        .scalar(
            "select sql from sqlite_master where type = 'table' and name = ?",
            Some(table),
        )
        .await?
        .unwrap_or_default();
    let order = match order {
        Some(order) => order.to_vec(),
        None => sqlite_definition::column_names(&create).map_err(refused)?,
    };
    let temporary = quote(&format!("__temp__{table}"));

    // Generated columns are computed again: only the stored ones are copied.
    let stored = target
        .texts("select name from pragma_table_xinfo(?) where hidden = 0", table)
        .await?;
    let copied = order
        .iter()
        .filter(|column| stored.contains(column))
        .map(|column| quote(column))
        .collect::<Vec<_>>()
        .join(", ");
    let attached = target
        .texts(
            "select sql from sqlite_master where tbl_name = ? and type in ('index', 'trigger') and sql is not null order by rowid",
            table,
        )
        .await?;

    // The AUTOINCREMENT counter goes on from where it was, not from the largest identifier left.
    let has_sequence = target
        .scalar::<i64>(
            "select count(*) from sqlite_master where name = 'sqlite_sequence'",
            None,
        )
        .await?
        .unwrap_or(0)
        > 0;
    let sequence = if has_sequence {
        target
            .scalar::<i64>("select seq from sqlite_sequence where name = ?", Some(table))
            .await?
    } else {
        None
    };
    let legacy_alter_table = target
        .scalar::<i64>("pragma legacy_alter_table", None)
        .await?
        .unwrap_or(0)
        == 1;
    let quoted_name = format!("'{}'", table.replace('\'', "''"));
    let rewritten = sqlite_definition::rewrite(&create, &temporary, &order, dropped_foreign_keys).map_err(refused)?;

    let mut statements = Vec::new();

    if !legacy_alter_table {
        statements.push("pragma legacy_alter_table = on".to_owned());
    }

    statements.push(rewritten);
    statements.push(format!(
        "insert into {temporary} ({copied}) select {copied} from {}",
        quote(table)
    ));
    statements.push(format!("drop table {}", quote(table)));
    statements.push(format!("alter table {temporary} rename to {}", quote(table)));

    if !legacy_alter_table {
        statements.push("pragma legacy_alter_table = off".to_owned());
    }

    statements.extend(attached);

    if let Some(sequence) = sequence {
        statements.push(format!("delete from sqlite_sequence where name = {quoted_name}"));
        statements.push(format!(
            "insert into sqlite_sequence (name, seq) values ({quoted_name}, {sequence})"
        ));
    }

    Ok(statements)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_column_moves_after_another_or_first() {
        let columns = names(&["id", "name", "email", "age"]);

        assert_eq!(
            reorder(&columns, "age", Some("id")),
            names(&["id", "age", "name", "email"])
        );
        assert_eq!(reorder(&columns, "email", None), names(&["email", "id", "name", "age"]));
        assert_eq!(reorder(&columns, "name", Some("name")), columns);
    }

    #[test]
    fn the_fewest_columns_move() {
        let from = names(&["a", "b", "c", "d"]);

        assert_eq!(
            moves(&from, &names(&["d", "a", "b", "c"])),
            vec![("d".to_owned(), None)]
        );
        assert_eq!(
            moves(&from, &names(&["a", "c", "b", "d"])),
            vec![("b".to_owned(), Some("c".to_owned()))]
        );
        assert!(moves(&from, &from).is_empty());
    }

    #[test]
    fn a_mysql_column_is_moved_with_its_own_definition() {
        assert_eq!(
            mysql_move("orders", "total", "decimal(10,2) NOT NULL DEFAULT '0.00'", Some("id")),
            "alter table `orders` modify column `total` decimal(10,2) NOT NULL DEFAULT '0.00' after `id`"
        );
    }
}
