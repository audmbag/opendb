//! Show or run the phases of a change of structure.
//!
//! PostgreSQL changes its structure in a transaction: a refused statement undoes the others. MySQL and MariaDB commit
//! each one at once, so their preview only writes the statements. SQLite runs them in a transaction too, its foreign
//! keys set aside before it starts, so that a table it rebuilds is never left half copied.

use laravel::db::schema::Schema;
use laravel::db::sqlx::{self, AssertSqlSafe};
use laravel::db::{AnyConnection, AnyTransaction, Decode, Driver as Engine, QueryError};

use crate::designer::builder::{self, Phase};
use crate::designer::{DesignError, positioner, recorder};

/// Where the statements run: the connection, or a transaction open on it.
pub enum Target<'a, 'c> {
    Connection(&'a AnyConnection),
    Transaction(&'a mut AnyTransaction<'c>),
}

impl Target<'_, '_> {
    pub fn engine(&self) -> Engine {
        match self {
            Self::Connection(connection) => connection.driver(),
            Self::Transaction(transaction) => transaction.driver(),
        }
    }

    pub fn schema(&mut self) -> Schema<'_> {
        match self {
            Self::Connection(connection) => connection.schema(),
            Self::Transaction(transaction) => transaction.schema(),
        }
    }

    pub async fn statement(&mut self, sql: &str) -> laravel::Result<()> {
        match self {
            Self::Connection(connection) => connection.query(AssertSqlSafe(sql.to_owned())).statement().await?,
            Self::Transaction(transaction) => transaction.query(AssertSqlSafe(sql.to_owned())).statement().await?,
        };

        Ok(())
    }

    /// The first value of the first row of the query, with the text bound when given, none when it has no row.
    pub async fn scalar<T: Decode>(&mut self, sql: &'static str, value: Option<&str>) -> laravel::Result<Option<T>> {
        let query = match self {
            Self::Connection(connection) => connection.query(sql),
            Self::Transaction(transaction) => transaction.query(sql),
        };

        match value {
            Some(value) => query.bind(value.to_owned()).scalar().await,
            None => query.scalar().await,
        }
    }

    /// The first value of each row of the query, a text, with the text bound.
    pub async fn texts(&mut self, sql: &'static str, value: &str) -> laravel::Result<Vec<String>> {
        let query = match self {
            Self::Connection(connection) => connection.query(sql),
            Self::Transaction(transaction) => transaction.query(sql),
        };
        let rows = query.bind(value.to_owned()).select().await?;

        rows.iter().map(|row| row.try_get::<String>(0)).collect()
    }
}

/// A refusal raised while a phase runs, carried through the transaction that it undoes.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Refused {
    pub statement: String,
    pub message: String,
}

/// Ends the transaction of a preview, which is always undone.
#[derive(Debug, thiserror::Error)]
#[error("the preview is undone")]
struct Undone;

/// The reason the database gave, rather than the wrapping of the query that failed.
pub fn reason(error: &laravel::Error) -> String {
    if let Some(refused) = error.downcast_ref::<Refused>() {
        return refused.message.clone();
    }

    match error.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Database(database)) => database.message().to_owned(),
        Some(other) => other.to_string(),
        None => error
            .chain()
            .last()
            .map_or_else(|| error.to_string(), ToString::to_string),
    }
}

/// The error of the designer for an error raised while running `statement`, or the statement the database refused.
fn failure(error: &laravel::Error, statement: &str) -> DesignError {
    if let Some(refused) = error.downcast_ref::<Refused>() {
        return DesignError::Failed {
            statement: refused.statement.clone(),
            message: refused.message.clone(),
        };
    }

    let statement = error
        .downcast_ref::<QueryError>()
        .map_or_else(|| statement.to_owned(), |failed| failed.query.sql.clone());

    DesignError::of_statement(statement, error)
}

/// Every statement the phases would run. MySQL and MariaDB only write them; the other engines run them in a
/// transaction that is always undone, so that each phase is written from the structure it will really find.
///
/// # Errors
///
/// When the database refuses a statement.
pub async fn preview(connection: &AnyConnection, phases: Vec<Phase>) -> Result<Vec<String>, DesignError> {
    match connection.driver() {
        Engine::MySql | Engine::MariaDb => {
            let mut statements = Vec::new();

            for phase in &phases {
                let mut target = Target::Connection(connection);

                statements.extend(
                    builder::compile(&mut target, phase)
                        .await
                        .map_err(|error| failure(&error, ""))?,
                );
            }

            Ok(statements)
        }
        _ => run_in_transaction(connection, phases, true).await,
    }
}

/// Run the phases, and give the statements that ran.
///
/// # Errors
///
/// When the database refuses a statement: on MySQL and MariaDB, the statements before it stay run.
pub async fn apply(connection: &AnyConnection, phases: Vec<Phase>) -> Result<Vec<String>, DesignError> {
    match connection.driver() {
        Engine::MySql | Engine::MariaDb => {
            let mut executed = Vec::new();

            for phase in &phases {
                let mut target = Target::Connection(connection);
                let statements = builder::compile(&mut target, phase)
                    .await
                    .map_err(|error| failure(&error, ""))?;

                for statement in statements {
                    target
                        .statement(&statement)
                        .await
                        .map_err(|error| failure(&error, &statement))?;
                    executed.push(statement);
                }
            }

            Ok(executed)
        }
        _ => run_in_transaction(connection, phases, false).await,
    }
}

/// Run the phases in one transaction, undone for a preview. SQLite sets its foreign keys aside before it starts, which
/// it cannot do inside a transaction, and checks them all before it commits.
async fn run_in_transaction(
    connection: &AnyConnection,
    phases: Vec<Phase>,
    undo: bool,
) -> Result<Vec<String>, DesignError> {
    let sqlite = connection.driver() == Engine::Sqlite;
    let work = async |transaction: &mut AnyTransaction<'_>| -> laravel::Result<()> {
        let mut target = Target::Transaction(transaction);

        for phase in &phases {
            run_phase(&mut target, phase).await?;
        }

        if undo { Err(Undone.into()) } else { Ok(()) }
    };

    let (result, recorded) = recorder::record(async {
        if sqlite {
            connection.schema().without_foreign_key_constraints(work).await
        } else {
            connection.transaction(work).await
        }
    })
    .await;

    match result {
        Ok(()) => Ok(recorded),
        Err(error) if error.is::<Undone>() => Ok(recorded),
        Err(error) => Err(failure(&error, recorded.last().map_or("", String::as_str))),
    }
}

/// Run a phase on the target. On SQLite, the schema builder runs its own steps; elsewhere, each statement it writes
/// runs on its own, so that the one refused is known.
pub async fn run_phase(target: &mut Target<'_, '_>, phase: &Phase) -> laravel::Result<()> {
    if target.engine() == Engine::Sqlite {
        return match phase {
            Phase::SqliteRebuild {
                table,
                order,
                dropped_foreign_keys,
            } => {
                for statement in
                    positioner::sqlite_rebuild(target, table, order.as_deref(), dropped_foreign_keys).await?
                {
                    target.statement(&statement).await?;
                }

                Ok(())
            }
            Phase::Statements(statements) => {
                for statement in statements {
                    target.statement(statement).await?;
                }

                Ok(())
            }
            phase => match builder::change(target.schema(), phase) {
                Some(change) => change.await,
                None => Ok(()),
            },
        };
    }

    for statement in builder::compile(target, phase).await? {
        target.statement(&statement).await?;
    }

    Ok(())
}
