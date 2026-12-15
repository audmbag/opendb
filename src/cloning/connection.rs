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
        /// The version of the server, such as 8.0.36.
        version: [u32; 3],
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
                    let mut connection = settings.connect_mysql(settings.mysql_options()).await?;
                    let version: String = sqlx::query_scalar("select version()")
                        .fetch_one(&mut connection)
                        .await?;

                    let mut numbers = version
                        .split(|character: char| !character.is_ascii_digit())
                        .map(|number| number.parse().unwrap_or(0));

                    Self::Mysql {
                        connection,
                        mariadb: version.to_lowercase().contains("mariadb"),
                        version: std::array::from_fn(|_| numbers.next().unwrap_or(0)),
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

    /// The version of a MySQL or MariaDB server.
    pub fn mysql_version(&self) -> Option<[u32; 3]> {
        match self {
            Self::Mysql { version, .. } => Some(*version),
            _ => None,
        }
    }

    /// Whether the database takes a default on a text, a blob or a json column: MySQL since 8.0.13, MariaDB since
    /// 10.2.
    pub fn takes_text_defaults(&self) -> bool {
        match self {
            Self::Mysql {
                mariadb: false,
                version,
                ..
            } => *version >= [8, 0, 13],
            _ => true,
        }
    }

    /// Whether the database enforces its check constraints: MySQL reads them without enforcing them before 8.0.16.
    pub fn enforces_checks(&self) -> bool {
        match self {
            Self::Mysql {
                mariadb: false,
                version,
                ..
            } => *version >= [8, 0, 16],
            _ => true,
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

    /// The length of the longest text of each column, in characters; none for an empty column.
    pub async fn longest_texts(&mut self, table: &str, columns: &[&str]) -> Result<Vec<Option<i64>>, sqlx::Error> {
        if columns.is_empty() {
            return Ok(Vec::new());
        }

        let family = self.family();
        let lengths: Vec<String> = columns
            .iter()
            .map(|column| {
                let column = quote(family, column);

                match family {
                    Family::Mysql => format!("cast(max(char_length({column})) as signed)"),
                    Family::Postgres => format!("max(char_length({column}::text))::bigint"),
                    Family::Sqlite => format!("max(length({column}))"),
                }
            })
            .collect();
        let sql = sqlx::AssertSqlSafe(format!("select {} from {}", lengths.join(", "), quote(family, table)));

        macro_rules! lengths {
            ($connection:expr) => {{
                let row = sqlx::query(sql).fetch_one($connection).await?;

                (0..columns.len()).map(|index| row.try_get(index)).collect()
            }};
        }

        match self {
            Self::Mysql { connection, .. } => lengths!(connection),
            Self::Postgres(connection) => lengths!(connection),
            Self::Sqlite(connection) => lengths!(connection),
        }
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

    /// How many rows of the table have a value in each of the columns.
    pub async fn count_filled_rows(&mut self, table: &str, columns: &[&str]) -> Result<u64, sqlx::Error> {
        let family = self.family();
        let filled: Vec<String> = columns
            .iter()
            .map(|column| format!("{} is not null", quote(family, column)))
            .collect();
        let sql = sqlx::AssertSqlSafe(format!(
            "select count(*) from {} where {}",
            quote(family, table),
            filled.join(" and ")
        ));
        let count: i64 = match self {
            Self::Mysql { connection, .. } => sqlx::query_scalar(sql).fetch_one(connection).await?,
            Self::Postgres(connection) => sqlx::query_scalar(sql).fetch_one(connection).await?,
            Self::Sqlite(connection) => sqlx::query_scalar(sql).fetch_one(connection).await?,
        };

        Ok(count.unsigned_abs())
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
                _ => Self::Mysql(settings.connect_mysql(settings.mysql_options().database("")).await?),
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
            // MySQL 5.7 and MariaDB before 11.6 would make it in latin1, which can't hold every text of the copy.
            Self::Mysql(connection) => {
                let sql = sqlx::AssertSqlSafe(format!(
                    "create database {} character set utf8mb4",
                    quote(Family::Mysql, name)
                ));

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
