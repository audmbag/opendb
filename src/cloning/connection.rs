//! One typed connection to each side of a cloning, kept for the whole cloning: the settings it changes, such as the
//! checks of foreign keys, last as long as it does.

use std::time::Duration;

use laravel::db::sqlx::{self, ConnectOptions, Connection, Row};

use crate::cloning::schema::Family;
use crate::models::{ConnectionError, ConnectionSettings, Driver};
use crate::ssh::Tunnels;

/// How long a database has to answer, so that an unreachable host fails quickly.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

pub enum Database {
    Mysql {
        connection: sqlx::MySqlConnection,
        /// MariaDB writes its defaults as SQL, where MySQL writes their values.
        mariadb: bool,
    },
    Postgres(sqlx::PgConnection),
    Sqlite(sqlx::SqliteConnection),
}

impl Database {
    /// Reach the database, through its SSH tunnel when it has one. `create` makes a SQLite file that doesn't exist.
    pub async fn open(settings: &ConnectionSettings, tunnels: &Tunnels, create: bool) -> Result<Self, ConnectionError> {
        let settings = settings.through(settings.forward(tunnels).await?);

        let database = tokio::time::timeout(CONNECT_TIMEOUT, async {
            Ok::<_, sqlx::Error>(match settings.driver {
                Driver::Mysql | Driver::Mariadb => {
                    let mut connection = settings.mysql_options().connect().await?;
                    let version: String = sqlx::query_scalar("select version()")
                        .fetch_one(&mut connection)
                        .await?;

                    Self::Mysql {
                        connection,
                        mariadb: version.to_lowercase().contains("mariadb"),
                    }
                }
                Driver::Pgsql => Self::Postgres(settings.postgres_options().connect().await?),
                Driver::Sqlite => Self::Sqlite(settings.sqlite_options().create_if_missing(create).connect().await?),
            })
        })
        .await
        .map_err(|_| ConnectionError::Failed("Connection timed out".to_owned()))?
        .map_err(|error| ConnectionError::Failed(error.to_string()))?;

        Ok(database)
    }

    pub fn family(&self) -> Family {
        match self {
            Self::Mysql { .. } => Family::Mysql,
            Self::Postgres(_) => Family::Postgres,
            Self::Sqlite(_) => Family::Sqlite,
        }
    }

    pub fn driver(&self) -> Driver {
        match self {
            Self::Mysql { mariadb: true, .. } => Driver::Mariadb,
            Self::Mysql { .. } => Driver::Mysql,
            Self::Postgres(_) => Driver::Pgsql,
            Self::Sqlite(_) => Driver::Sqlite,
        }
    }

    /// Run statements without parameters, such as those that create a table.
    pub async fn execute(&mut self, sql: &str) -> Result<(), sqlx::Error> {
        let sql = sqlx::AssertSqlSafe(sql.to_owned());

        match self {
            Self::Mysql { connection, .. } => sqlx::raw_sql(sql).execute(connection).await.map(|_| ()),
            Self::Postgres(connection) => sqlx::raw_sql(sql).execute(connection).await.map(|_| ()),
            Self::Sqlite(connection) => sqlx::raw_sql(sql).execute(connection).await.map(|_| ()),
        }
    }

    /// The number of rows of a table, to show the progress of its copy.
    pub async fn count(&mut self, table: &str) -> Result<i64, sqlx::Error> {
        let sql = sqlx::AssertSqlSafe(format!("select count(*) from {}", quote(self.family(), table)));

        match self {
            Self::Mysql { connection, .. } => sqlx::query_scalar(sql).fetch_one(connection).await,
            Self::Postgres(connection) => sqlx::query_scalar(sql).fetch_one(connection).await,
            Self::Sqlite(connection) => sqlx::query_scalar(sql).fetch_one(connection).await,
        }
    }

    /// Which of the given columns of a SQLite table hold a blob, whatever they declare.
    pub async fn hold_blobs(&mut self, table: &str, columns: &[&str]) -> Result<Vec<bool>, sqlx::Error> {
        let Self::Sqlite(connection) = self else {
            return Ok(vec![false; columns.len()]);
        };

        if columns.is_empty() {
            return Ok(Vec::new());
        }

        let tests: Vec<String> = columns
            .iter()
            .map(|column| format!("max(typeof({}) = 'blob')", quote(Family::Sqlite, column)))
            .collect();
        let sql = sqlx::AssertSqlSafe(format!(
            "select {} from {}",
            tests.join(", "),
            quote(Family::Sqlite, table)
        ));
        let row = sqlx::query(sql).fetch_one(connection).await?;

        (0..columns.len())
            .map(|index| Ok(row.try_get::<Option<i64>, _>(index)? == Some(1)))
            .collect()
    }

    /// Whether a PostgreSQL numeric column holds a number of more than 15 digits, which SQLite would round.
    pub async fn holds_long_numbers(&mut self, table: &str, column: &str) -> Result<bool, sqlx::Error> {
        let Self::Postgres(connection) = self else {
            return Ok(false);
        };
        let column = quote(Family::Postgres, column);
        let sql = sqlx::AssertSqlSafe(format!(
            "select exists(select 1 from {} where length(trim(both '0' from translate(abs({column})::text, '.', ''))) > 15)",
            quote(Family::Postgres, table)
        ));

        sqlx::query_scalar(sql).fetch_one(connection).await
    }

    /// Whether a MySQL time column holds a duration: negative, or of a day or more.
    pub async fn holds_durations(&mut self, table: &str, column: &str) -> Result<bool, sqlx::Error> {
        let Self::Mysql { connection, .. } = self else {
            return Ok(false);
        };
        let column = quote(Family::Mysql, column);
        let sql = sqlx::AssertSqlSafe(format!(
            "select cast(exists(select 1 from {} where {column} < '00:00:00' or {column} >= '24:00:00') as signed)",
            quote(Family::Mysql, table)
        ));

        Ok(sqlx::query_scalar::<_, i64>(sql).fetch_one(connection).await? == 1)
    }

    /// The largest value of an integer column, if the table has a row: past `i64::MAX`, that one.
    pub async fn largest_key(&mut self, table: &str, column: &str) -> Result<Option<i64>, sqlx::Error> {
        let family = self.family();
        let (table, column) = (quote(family, table), quote(family, column));
        let sql = sqlx::AssertSqlSafe(match family {
            Family::Mysql => format!("select cast(max({column}) as char) from {table}"),
            Family::Postgres => format!("select max({column})::text from {table}"),
            Family::Sqlite => format!("select cast(max({column}) as text) from {table}"),
        });
        let largest: Option<String> = match self {
            Self::Mysql { connection, .. } => sqlx::query_scalar(sql).fetch_one(connection).await?,
            Self::Postgres(connection) => sqlx::query_scalar(sql).fetch_one(connection).await?,
            Self::Sqlite(connection) => sqlx::query_scalar(sql).fetch_one(connection).await?,
        };

        Ok(largest.and_then(|largest| {
            let largest = largest.trim();

            largest
                .parse::<i64>()
                .ok()
                .or_else(|| largest.parse::<u64>().ok().map(|_| i64::MAX))
        }))
    }

    pub async fn close(self) {
        let _ = match self {
            Self::Mysql { connection, .. } => connection.close().await,
            Self::Postgres(connection) => connection.close().await,
            Self::Sqlite(connection) => connection.close().await,
        };
    }
}

/// A table or column name in the engine's quotes, a quote inside doubled.
pub fn quote(family: Family, name: &str) -> String {
    match family {
        Family::Mysql => format!("`{}`", name.replace('`', "``")),
        Family::Postgres | Family::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// Whether the database of the settings exists on its server; a SQLite file exists or not.
pub async fn database_exists(settings: &ConnectionSettings, tunnels: &Tunnels) -> Result<bool, ConnectionError> {
    if settings.driver == Driver::Sqlite {
        return Ok(std::path::Path::new(&settings.database).is_file());
    }

    let mut server = Server::open(settings, tunnels).await?;
    let exists = server.has_database(&settings.database).await;

    server.close().await;

    exists.map_err(|error| ConnectionError::Failed(error.to_string()))
}

/// Create the database of the settings on its server unless it exists; a SQLite file is created when it is opened.
pub async fn create_database(settings: &ConnectionSettings, tunnels: &Tunnels) -> Result<(), ConnectionError> {
    if settings.driver == Driver::Sqlite {
        return Ok(());
    }

    let mut server = Server::open(settings, tunnels).await?;
    let created = server.create_database(&settings.database).await;

    server.close().await;

    created.map_err(|error| ConnectionError::Failed(error.to_string()))
}

/// A connection to the server itself rather than to one of its databases, to see or create one.
enum Server {
    Mysql(sqlx::MySqlConnection),
    Postgres(sqlx::PgConnection),
}

impl Server {
    async fn open(settings: &ConnectionSettings, tunnels: &Tunnels) -> Result<Self, ConnectionError> {
        let settings = settings.through(settings.forward(tunnels).await?);

        tokio::time::timeout(CONNECT_TIMEOUT, async {
            Ok::<_, sqlx::Error>(match settings.driver {
                Driver::Pgsql => Self::Postgres(settings.postgres_options().database("postgres").connect().await?),
                _ => Self::Mysql(settings.mysql_options().database("").connect().await?),
            })
        })
        .await
        .map_err(|_| ConnectionError::Failed("Connection timed out".to_owned()))?
        .map_err(|error| ConnectionError::Failed(error.to_string()))
    }

    async fn has_database(&mut self, name: &str) -> Result<bool, sqlx::Error> {
        match self {
            Self::Mysql(connection) => sqlx::query("select 1 from information_schema.schemata where schema_name = ?")
                .bind(name)
                .fetch_optional(connection)
                .await
                .map(|row| row.is_some()),
            Self::Postgres(connection) => sqlx::query("select 1 from pg_database where datname = $1")
                .bind(name)
                .fetch_optional(connection)
                .await
                .map(|row| row.is_some()),
        }
    }

    async fn create_database(&mut self, name: &str) -> Result<(), sqlx::Error> {
        if self.has_database(name).await? {
            return Ok(());
        }

        match self {
            Self::Mysql(connection) => {
                let sql = sqlx::AssertSqlSafe(format!("create database {}", quote(Family::Mysql, name)));

                sqlx::raw_sql(sql).execute(connection).await.map(|_| ())
            }
            Self::Postgres(connection) => {
                let sql = sqlx::AssertSqlSafe(format!("create database {}", quote(Family::Postgres, name)));

                sqlx::raw_sql(sql).execute(connection).await.map(|_| ())
            }
        }
    }

    async fn close(self) {
        let _ = match self {
            Self::Mysql(connection) => connection.close().await,
            Self::Postgres(connection) => connection.close().await,
        };
    }
}
