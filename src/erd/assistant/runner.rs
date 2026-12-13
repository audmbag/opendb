//! Show or run the changes of a plan with the designer of tables, one after the other.
//!
//! PostgreSQL and SQLite make them all in one transaction: a refused statement undoes the others. MySQL and MariaDB
//! commit each statement at once: the changes made before a refused one stay.

use laravel::db::{AnyConnection, Driver as Engine};
use serde::Serialize;

use crate::cloning::connection::quote;
use crate::cloning::schema::Family;
use crate::designer::builder::{self, Phase};
use crate::designer::{ColumnDesign, DesignError, TableDesign, runner};
use crate::erd::assistant::planner::{ChangeKind, SchemaChange, SchemaChangePlan};

/// A change that ran, or was about to.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Ran {
    pub kind: ChangeKind,
    pub table: Option<String>,
}

/// A change of the plan the database refused, with the changes that ran before it and stay made.
#[derive(Debug)]
pub struct Refused {
    pub error: DesignError,
    pub applied: Vec<Ran>,
}

struct Step {
    change: Ran,
    phases: Vec<Phase>,
}

/// Every statement the plan would run.
///
/// # Errors
///
/// When the database refuses a statement, or a change cannot be written for its engine.
pub async fn preview(connection: &AnyConnection, plan: &SchemaChangePlan) -> Result<Vec<String>, DesignError> {
    let phases = steps(connection, plan)
        .await?
        .into_iter()
        .flat_map(|step| step.phases)
        .collect();

    runner::preview(connection, phases).await
}

/// Run the plan, and give the statements that ran.
///
/// # Errors
///
/// When the database refuses a change, with the changes that stay made before it.
pub async fn apply(connection: &AnyConnection, plan: &SchemaChangePlan) -> Result<Vec<String>, Refused> {
    let steps = steps(connection, plan).await.map_err(|error| Refused {
        error,
        applied: Vec::new(),
    })?;

    if !matches!(connection.driver(), Engine::MySql | Engine::MariaDb) {
        let phases = steps.into_iter().flat_map(|step| step.phases).collect();

        return runner::apply(connection, phases).await.map_err(|error| Refused {
            error,
            applied: Vec::new(),
        });
    }

    let mut statements = Vec::new();
    let mut applied = Vec::new();

    for step in steps {
        match runner::apply(connection, step.phases).await {
            Ok(ran) => {
                statements.extend(ran);
                applied.push(step.change);
            }
            Err(error) => return Err(Refused { error, applied }),
        }
    }

    Ok(statements)
}

/// The phases of each change in the order they run; the keys of the tables created in a cycle are added once every
/// table is created.
async fn steps(connection: &AnyConnection, plan: &SchemaChangePlan) -> Result<Vec<Step>, DesignError> {
    let mut steps = Vec::new();
    let mut deferred = Vec::new();

    for change in &plan.changes {
        if change.kind != ChangeKind::Create && !deferred.is_empty() {
            steps.append(&mut deferred);
        }

        steps.push(Step {
            change: Ran {
                kind: change.kind.clone(),
                table: change.table.clone(),
            },
            phases: phases(connection, change).await?,
        });

        if change.kind == ChangeKind::Create && !change.deferred_foreign_keys.is_empty() {
            deferred.push(Step {
                change: Ran {
                    kind: ChangeKind::Alter,
                    table: change.table.clone(),
                },
                phases: deferred_foreign_keys(connection, change).await?,
            });
        }
    }

    steps.append(&mut deferred);

    Ok(steps)
}

async fn phases(connection: &AnyConnection, change: &SchemaChange) -> Result<Vec<Phase>, DesignError> {
    match (&change.kind, &change.design, &change.current) {
        (ChangeKind::Create, Some(design), _) => Ok(builder::create(design)),
        (ChangeKind::Alter, Some(design), Some(current)) => builder::alter(connection, current, design).await,
        (ChangeKind::Drop, _, _) => Ok(vec![Phase::Statements(vec![format!(
            "drop table {}",
            quote(family(connection), change.from.as_deref().unwrap_or_default())
        )])]),
        (ChangeKind::Raw, _, _) => Ok(vec![Phase::Statements(change.statement.clone().into_iter().collect())]),
        _ => Ok(Vec::new()),
    }
}

/// The keys of a table created in a cycle, added once the tables they reference exist: the table is changed from the
/// design it was just created with, its columns, indexes and other keys left as they are.
async fn deferred_foreign_keys(connection: &AnyConnection, change: &SchemaChange) -> Result<Vec<Phase>, DesignError> {
    let Some(design) = &change.design else {
        return Ok(Vec::new());
    };
    let current = TableDesign {
        columns: design
            .columns
            .iter()
            .map(|column| ColumnDesign {
                original: Some(column.name.clone()),
                changed: false,
                ..column.clone()
            })
            .collect(),
        indexes: Vec::new(),
        foreign_keys: Vec::new(),
        primary_key_name: None,
        ..design.clone()
    };
    let target = TableDesign {
        foreign_keys: change.deferred_foreign_keys.clone(),
        ..current.clone()
    };

    builder::alter(connection, &current, &target).await
}

fn family(connection: &AnyConnection) -> Family {
    match connection.driver() {
        Engine::Postgres => Family::Postgres,
        Engine::Sqlite => Family::Sqlite,
        _ => Family::Mysql,
    }
}
