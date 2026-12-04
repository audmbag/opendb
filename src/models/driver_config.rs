use laravel::config::database::ConnectionConfig;
use laravel::crypt::Encrypted;
use laravel::db::sqlx::mysql::MySqlConnectOptions;
use laravel::db::sqlx::postgres::PgConnectOptions;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;
use laravel::db::{self, AnyConnection, DatabaseManager};
use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::prelude::*;
use laravel::str::Ulid;
use serde::{Deserialize, Serialize};

use crate::models::Project;

/// The database systems a project may connect to, with how the pages show them.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    Mysql,
    Mariadb,
    Pgsql,
    Sqlite,
}

impl Driver {
    pub fn id(self) -> &'static str {
        match self {
            Driver::Mysql => "mysql",
            Driver::Mariadb => "mariadb",
            Driver::Pgsql => "pgsql",
            Driver::Sqlite => "sqlite",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Driver::Mysql => "MySQL",
            Driver::Mariadb => "MariaDB",
            Driver::Pgsql => "PostgreSQL",
            Driver::Sqlite => "SQLite",
        }
    }

    pub fn icon(self) -> String {
        format!("/assets/images/{}.png", self.id())
    }
}

/// Whether the database is on this machine, on another server or behind an SSH tunnel: shown to every member of the
/// project, even to those who may not see the SSH configuration itself.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionLocation {
    Local,
    Remote,
    Ssh,
}

const LOCAL_HOSTS: [&str; 5] = ["localhost", "::1", "[::1]", "0.0.0.0", "host.docker.internal"];

#[model]
pub struct DriverConfig {
    pub id: u64,
    pub driver_id: Driver,
    pub project_id: Ulid,
    #[serde(skip)]
    pub host: Option<Encrypted<String>>,
    pub port: Option<String>,
    #[serde(skip)]
    pub database: Option<Encrypted<String>>,
    #[serde(skip)]
    pub username: Option<Encrypted<String>>,
    #[serde(skip)]
    pub password: Option<Encrypted<String>>,
    #[serde(skip)]
    pub ssh: Option<Encrypted<serde_json::Value>>,
    #[serde(skip)]
    pub disabled_tables: Option<Encrypted<Vec<String>>>,
    #[default]
    pub read_only: bool,

    #[belongs_to]
    pub project: BelongsTo<Project>,
}

impl DriverConfig {
    /// What the connection needs to reach the database, its secrets decrypted.
    pub fn settings(&self) -> ConnectionSettings {
        let reveal = |value: &Option<Encrypted<String>>| value.as_deref().cloned();

        ConnectionSettings {
            driver: self.driver_id,
            host: reveal(&self.host),
            port: self.port.clone(),
            username: reveal(&self.username),
            password: reveal(&self.password),
            database: reveal(&self.database).unwrap_or_default(),
        }
    }

    /// The address of the database, its password masked.
    pub fn connection_string(&self) -> String {
        self.settings().connection_string()
    }

    /// The tables of the project's database, with whether its agent may read them. A table kept from the agent is
    /// left out of its clones too.
    pub async fn tables_info(&self, database: &DatabaseManager) -> Result<Vec<TableInfo>, String> {
        let disabled = self.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);
        let tables = self.settings().tables(database).await?;

        Ok(tables
            .into_iter()
            .map(|table| {
                let enabled = !disabled.contains(&table.name);

                TableInfo {
                    name: table.name,
                    columns: table.columns,
                    agent_access_enabled: enabled,
                    cloning_including_enabled: enabled,
                }
            })
            .collect())
    }

    pub fn connection_location(&self) -> ConnectionLocation {
        let has_ssh = self
            .ssh
            .as_deref()
            .is_some_and(|ssh| !ssh.is_null() && ssh != &serde_json::json!({}));

        if self.driver_id == Driver::Sqlite {
            ConnectionLocation::Local
        } else if has_ssh {
            ConnectionLocation::Ssh
        } else if is_local_host(&self.settings().host.unwrap_or_default().trim().to_lowercase()) {
            ConnectionLocation::Local
        } else {
            ConnectionLocation::Remote
        }
    }
}

/// A table of a project's database, as the page of its tables shows it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableInfo {
    pub name: String,
    pub columns: i64,
    pub agent_access_enabled: bool,
    pub cloning_including_enabled: bool,
}

/// How long the database has to answer, so that an unreachable host fails quickly.
const CONNECTION_TIMEOUT: i64 = 5;

/// The connection to a project's database, as typed in its form or read from its saved configuration.
#[derive(Clone, Debug)]
pub struct ConnectionSettings {
    pub driver: Driver,
    pub host: Option<String>,
    pub port: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub database: String,
}

/// A table of a project's database, as the database lists it.
#[derive(Clone, Debug, db::FromRow)]
pub struct TableColumns {
    pub name: String,
    pub columns: i64,
}

impl ConnectionSettings {
    /// The address of the database, its password masked.
    pub fn connection_string(&self) -> String {
        if self.driver == Driver::Sqlite {
            return format!("sqlite://{}", self.database);
        }

        format!(
            "{}://{}:[password]@{}:{}/{}",
            self.driver.id(),
            self.username.as_deref().unwrap_or_default(),
            self.host.as_deref().unwrap_or_default(),
            self.port.as_deref().unwrap_or_default(),
            self.database,
        )
    }

    /// Typed options rather than a URL, so that a password with `@` or `/` needs no escaping. A SQLite file is never
    /// created by a test.
    pub fn connection_config(&self) -> ConnectionConfig {
        let config = match self.driver {
            Driver::Sqlite => ConnectionConfig::sqlite(
                SqliteConnectOptions::new()
                    .filename(&self.database)
                    .create_if_missing(false),
            ),
            Driver::Pgsql => {
                let mut options = PgConnectOptions::new()
                    .host(self.host.as_deref().unwrap_or("127.0.0.1"))
                    .username(self.username.as_deref().unwrap_or_default())
                    .password(self.password.as_deref().unwrap_or_default())
                    .database(&self.database);

                if let Some(port) = self.port() {
                    options = options.port(port);
                }

                ConnectionConfig::postgres(options)
            }
            Driver::Mysql => ConnectionConfig::mysql(self.mysql_options()),
            Driver::Mariadb => ConnectionConfig::mariadb(self.mysql_options()),
        };

        config.acquire_timeout(CONNECTION_TIMEOUT.seconds())
    }

    /// Reach the database once, then close the connection. The error is the driver's own message, shown as is.
    pub async fn test(&self, database: &DatabaseManager) -> Result<(), String> {
        let connection = self.connect(database)?;
        let answer = connection.server_version().await;

        connection.close().await;

        answer.map(|_| ()).map_err(|error| root_cause(&error))
    }

    /// The tables of the database with their number of columns, by name. One query for them all, rather than one per
    /// table, so that a remote database answers quickly.
    pub async fn tables(&self, database: &DatabaseManager) -> Result<Vec<TableColumns>, String> {
        let connection = self.connect(database)?;
        let query = match self.driver {
            Driver::Pgsql => db::query!(
                connection,
                "select c.relname as name, count(a.attnum) as columns from pg_class c \
                 join pg_namespace n on n.oid = c.relnamespace \
                 left join pg_attribute a on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped \
                 where c.relkind in ('r', 'p') and n.nspname = any(current_schemas(false)) \
                 group by n.nspname, c.relname order by c.relname"
            ),
            Driver::Mysql | Driver::Mariadb => db::query!(
                connection,
                "select t.table_name as `name`, count(c.column_name) as `columns` from information_schema.tables t \
                 left join information_schema.columns c on c.table_schema = t.table_schema and c.table_name = t.table_name \
                 where t.table_schema = database() and t.table_type in ('BASE TABLE', 'SYSTEM VERSIONED') \
                 group by t.table_name order by t.table_name"
            ),
            Driver::Sqlite => db::query!(
                connection,
                "select t.name, (select count(*) from pragma_table_xinfo(t.name, 'main') where hidden <> 1) as columns \
                 from pragma_table_list t where t.schema = 'main' and t.type in ('table', 'virtual') \
                 and t.name not like 'sqlite!_%' escape '!' order by t.name"
            ),
        };
        let tables = query.select_as::<TableColumns>().await;

        connection.close().await;

        tables.map_err(|error| root_cause(&error))
    }

    fn connect(&self, database: &DatabaseManager) -> Result<AnyConnection, String> {
        database
            .connect(self.connection_config())
            .map_err(|error| root_cause(&error))
    }

    fn port(&self) -> Option<u16> {
        self.port.as_deref().and_then(|port| port.trim().parse().ok())
    }

    fn mysql_options(&self) -> MySqlConnectOptions {
        let mut options = MySqlConnectOptions::new()
            .host(self.host.as_deref().unwrap_or("127.0.0.1"))
            .username(self.username.as_deref().unwrap_or_default())
            .password(self.password.as_deref().unwrap_or_default())
            .database(&self.database);

        if let Some(port) = self.port() {
            options = options.port(port);
        }

        options
    }
}

/// The reason the database gave, such as a refused password, rather than the pool's « couldn't acquire a connection »
/// that wraps it.
fn root_cause(error: &laravel::Error) -> String {
    error
        .chain()
        .last()
        .map_or_else(|| error.to_string(), ToString::to_string)
}

/// A host left empty is the default one of the drivers, this machine; the whole 127.0.0.0/8 block is the loopback.
fn is_local_host(host: &str) -> bool {
    host.is_empty()
        || LOCAL_HOSTS.contains(&host)
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|address| address.octets()[0] == 127)
}

#[factory(DriverConfig)]
pub struct DriverConfigFactory;

impl DriverConfigFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<DriverConfig> {
        create!(DriverConfig {
            project: Project::factory(),
            driver_id: Driver::Mysql,
            host: "127.0.0.1",
            port: "3306",
            database: "opendb",
            username: "root",
            password: "secret",
        })
    }
}
