//! What can be done to a table as a whole: rename it, empty it, drop it or copy it under another name.

use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{AnyConnection, Driver as Engine};

use crate::cloning::connection::quote;
use crate::cloning::schema::Family;
use crate::designer::builder::{self, Phase};
use crate::designer::runner::{self, Target};
use crate::designer::{DesignError, catalog, reader, require_table};
use crate::privileges::Privilege;
use crate::tables::Browser;

fn family(connection: &AnyConnection) -> Family {
    match connection.driver() {
        Engine::Postgres => Family::Postgres,
        Engine::Sqlite => Family::Sqlite,
        _ => Family::Mysql,
    }
}

/// Give the table another name. Its privileges follow it once renamed, which the caller sees to.
///
/// # Errors
///
/// When the table is out of reach, or the database refuses the statement.
pub async fn rename(browser: &Browser, connection: &AnyConnection, table: &str, name: &str) -> Result<(), DesignError> {
    browser.require(Privilege::Alter, Some(table))?;
    require_table(browser, table)?;

    runner::apply(
        connection,
        vec![Phase::Rename {
            from: table.to_owned(),
            to: name.to_owned(),
        }],
    )
    .await
    .map(|_| ())
}

/// Delete every row and start the identifiers again from the first, and give the number of rows deleted. A table
/// referenced by another one is refused by MySQL and PostgreSQL rather than emptied with the rows referencing it.
///
/// # Errors
///
/// When the table is out of reach, or the database refuses the statement.
pub async fn truncate(browser: &Browser, connection: &AnyConnection, table: &str) -> Result<i64, DesignError> {
    browser.require(Privilege::Drop, Some(table))?;
    require_table(browser, table)?;

    let quoted = quote(family(connection), table);
    let count: i64 = connection
        .query(AssertSqlSafe(format!("select count(*) from {quoted}")))
        .scalar()
        .await
        .map_err(|error| DesignError::of_statement("", &error))?
        .unwrap_or(0);
    let statement = match connection.driver() {
        Engine::Postgres => format!("truncate table {quoted} restart identity"),
        Engine::Sqlite => format!("delete from {quoted}"),
        _ => format!("truncate table {quoted}"),
    };
    let mut target = Target::Connection(connection);

    target
        .statement(&statement)
        .await
        .map_err(|error| DesignError::of_statement(statement.clone(), &error))?;

    // Only the tables with an AUTOINCREMENT column have a sequence.
    if connection.driver() == Engine::Sqlite {
        let _ = connection
            .query("delete from sqlite_sequence where name = ?")
            .bind(table.to_owned())
            .statement()
            .await;
    }

    Ok(count)
}

/// Drop the table. Its privileges go with it, which the caller sees to.
///
/// # Errors
///
/// When the table is out of reach, or the database refuses the statement.
pub async fn drop(browser: &Browser, connection: &AnyConnection, table: &str) -> Result<(), DesignError> {
    browser.require(Privilege::Drop, Some(table))?;
    require_table(browser, table)?;

    let statement = format!("drop table {}", quote(family(connection), table));

    Target::Connection(connection)
        .statement(&statement)
        .await
        .map_err(|error| DesignError::of_statement(statement.clone(), &error))
}

/// A new table with the same columns, keys and indexes, and the rows of the original one when asked for. Indexes and
/// foreign keys take the default names of the new table, as their names are unique in a schema.
///
/// # Errors
///
/// When the user may not create a table or read this one, or the database refuses a statement.
pub async fn duplicate(
    browser: &Browser,
    connection: &AnyConnection,
    table: &str,
    name: &str,
    with_rows: bool,
) -> Result<(), DesignError> {
    browser.require(Privilege::Create, None)?;
    browser.require(Privilege::Select, Some(table))?;
    require_table(browser, table)?;

    let design = reader::read(connection, table).await?;
    let family = family(connection);
    let columns = design
        .columns
        .iter()
        .map(|column| quote(family, &column.name))
        .collect::<Vec<_>>()
        .join(", ");
    let mut copy = design.clone();

    copy.name = name.to_owned();
    copy.primary_key_name = None;

    for column in &mut copy.columns {
        column.original = None;

        if column.kind == catalog::CUSTOM {
            column.kind = "text".to_owned();
        }
    }

    for index in &mut copy.indexes {
        index.original = None;
        index.name = None;
    }

    for foreign_key in &mut copy.foreign_keys {
        foreign_key.original = None;
        foreign_key.name = None;
    }

    let mut phases = builder::create(&copy);

    if with_rows {
        phases.push(Phase::Statements(vec![format!(
            "insert into {} ({columns}) select {columns} from {}",
            quote(family, name),
            quote(family, table)
        )]));
    }

    runner::apply(connection, phases).await.map(|_| ())
}
