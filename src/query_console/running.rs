//! The runs of the editor in progress, each with the connection it runs on, so that another request can interrupt it:
//! MySQL and PostgreSQL stop a query of another connection by its number. SQLite runs in the process of opendb, with
//! nothing to interrupt from outside.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use laravel::container::singleton;
use laravel::db::sqlx;
use laravel::str::Ulid;

use crate::cloning::connection::Database;

/// The run of a project, named by the id the editor gave it.
type RunKey = (Ulid, String);

pub struct RunningQueries {
    connections: Arc<Mutex<HashMap<RunKey, i64>>>,
}

#[singleton]
async fn running_queries() -> laravel::Result<RunningQueries> {
    Ok(RunningQueries {
        connections: Arc::default(),
    })
}

/// Why a run could not be interrupted, as a key of lang/.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum CancelError {
    #[error("tables.console.errors.cannot_cancel")]
    Unsupported,
    #[error("tables.console.errors.already_finished")]
    AlreadyFinished,
    #[error("tables.console.cancel_failed")]
    Failed,
}

/// Forgets the run once it is over, however it ends.
pub struct RunningQuery {
    connections: Arc<Mutex<HashMap<RunKey, i64>>>,
    key: RunKey,
}

impl Drop for RunningQuery {
    fn drop(&mut self) {
        self.connections
            .lock()
            .expect("the runs are never poisoned")
            .remove(&self.key);
    }
}

impl RunningQueries {
    /// Note the connection of the run, when its engine can interrupt it.
    pub async fn start(&self, project_id: Ulid, run_id: &str, database: &mut Database) -> Option<RunningQuery> {
        let connection_id = connection_id(database).await?;
        let key = (project_id, run_id.to_owned());

        self.connections
            .lock()
            .expect("the runs are never poisoned")
            .insert(key.clone(), connection_id);

        Some(RunningQuery {
            connections: self.connections.clone(),
            key,
        })
    }

    /// Interrupt the run from another connection: it then ends with the error of the database.
    ///
    /// # Errors
    ///
    /// When the engine cannot interrupt a query, the run is already over, or the database refused.
    pub async fn cancel(&self, project_id: Ulid, run_id: &str, database: &mut Database) -> Result<(), CancelError> {
        if matches!(database, Database::Sqlite(_)) {
            return Err(CancelError::Unsupported);
        }

        let connection_id = self
            .connections
            .lock()
            .expect("the runs are never poisoned")
            .get(&(project_id, run_id.to_owned()))
            .copied()
            .ok_or(CancelError::AlreadyFinished)?;

        let cancelled = match database {
            // KILL QUERY stops the query without closing its connection, which gives the run the error of MySQL.
            Database::Mysql { connection, .. } => {
                sqlx::raw_sql(sqlx::AssertSqlSafe(format!("KILL QUERY {connection_id}")))
                    .execute(&mut *connection)
                    .await
                    .is_ok()
            }
            Database::Postgres(connection) => sqlx::query_scalar::<_, bool>("select pg_cancel_backend($1)")
                .bind(i32::try_from(connection_id).unwrap_or_default())
                .fetch_one(&mut *connection)
                .await
                .unwrap_or(false),
            Database::Sqlite(_) => false,
        };

        if cancelled { Ok(()) } else { Err(CancelError::Failed) }
    }
}

/// The number the server gives the connection, none for SQLite.
async fn connection_id(database: &mut Database) -> Option<i64> {
    match database {
        Database::Mysql { connection, .. } => sqlx::query_scalar::<_, u64>("select connection_id()")
            .fetch_one(&mut *connection)
            .await
            .ok()
            .and_then(|id| i64::try_from(id).ok()),
        Database::Postgres(connection) => sqlx::query_scalar::<_, i32>("select pg_backend_pid()")
            .fetch_one(&mut *connection)
            .await
            .ok()
            .map(i64::from),
        Database::Sqlite(_) => None,
    }
}
