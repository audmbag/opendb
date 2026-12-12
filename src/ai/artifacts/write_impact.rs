//! The rows a query of WriteQuery waiting for the approval of the user would change, counted by running it in a
//! transaction always rolled back, so that the user decides knowing its reach.

use laravel::db::sqlx;
use serde_json::Value;
use sqlparser::ast::{ObjectName, Statement};

use crate::ai::artifacts::ArtifactError;
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::{guards, statement};
use crate::cloning::connection::Database;
use crate::models::Driver;
use crate::tables::Browser;

/// The rows the call would change, or none for a query that neither updates nor deletes rows, or whose changes could
/// not all be rolled back. The query passes the guards of WriteQuery first.
pub async fn affected_rows(
    browser: &mut Browser,
    arguments: &Value,
    hidden_tables: &[String],
) -> Result<Option<u64>, ArtifactError> {
    let sql = arguments["query"].as_str().unwrap_or_default().trim();
    let query = BoundQuery::new(sql, arguments.get("bindings")).map_err(ArtifactError::Text)?;
    let driver = browser.database.driver();

    guards::assert_writable(&query, driver).map_err(ArtifactError::Text)?;
    guards::assert_query_allowed(sql, hidden_tables).map_err(ArtifactError::Text)?;

    let Some(statement) = guards::statement(&query, driver) else {
        return Ok(None);
    };

    if !matches!(statement, Statement::Update(_) | Statement::Delete(_)) || !rolls_back(browser, &statement).await? {
        return Ok(None);
    }

    statement::rows_changed_without_writing(&mut browser.database, &query)
        .await
        .map(Some)
        .map_err(|error| ArtifactError::Text(statement::error_message(&error)))
}

/// Whether everything the statement changes can be rolled back. PostgreSQL and SQLite roll back all of it. MySQL only
/// rolls back the tables of an engine with transactions, InnoDB: every table the statement names must be one, in the
/// database of the project, and none may have a trigger, which could write elsewhere.
pub(crate) async fn rolls_back(browser: &mut Browser, statement: &Statement) -> Result<bool, ArtifactError> {
    if !matches!(browser.database.driver(), Driver::Mysql | Driver::Mariadb) {
        return Ok(true);
    }

    let relations = guards::relations(statement);

    if relations.iter().any(|name| name.0.len() > 1) {
        return Ok(false);
    }

    let tables: Vec<String> = relations.iter().filter_map(table_name).collect();

    if browser
        .schema
        .triggers
        .iter()
        .any(|trigger| tables.iter().any(|table| table.eq_ignore_ascii_case(&trigger.table)))
    {
        return Ok(false);
    }

    let Database::Mysql { connection, .. } = &mut browser.database else {
        return Ok(false);
    };
    let engines: Vec<(String, Option<String>)> = sqlx::query_as(
        "select cast(table_name as char), cast(engine as char) from information_schema.tables \
         where table_schema = database()",
    )
    .fetch_all(connection)
    .await
    .map_err(|error| ArtifactError::Text(statement::error_message(&error)))?;

    // A name that is no table of the database, such as the name of a CTE, changes nothing itself.
    Ok(tables.iter().all(|table| {
        engines
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(table))
            .is_none_or(|(_, engine)| {
                engine
                    .as_deref()
                    .is_some_and(|engine| engine.eq_ignore_ascii_case("InnoDB"))
            })
    }))
}

fn table_name(name: &ObjectName) -> Option<String> {
    name.0.last()?.as_ident().map(|ident| ident.value.clone())
}
