use laravel::config::database::ConnectionConfig;
use laravel::crypt::Encrypted;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use laravel::db::sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlSslMode};
use laravel::db::sqlx::postgres::PgConnectOptions;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;
use laravel::db::sqlx::{self, ConnectOptions as _, Connection as _};
use laravel::db::{self, AnyConnection, DatabaseManager};
use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model, update};
use laravel::prelude::*;
use laravel::str::Ulid;
use serde::{Deserialize, Serialize};

use crate::models::Project;
use crate::ssh::{SshSettings, TunnelError, Tunnels};

/// The database systems a project may connect to, with how the pages show them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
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
    pub ssh: Option<Encrypted<SshSettings>>,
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
            ssh: self.ssh.as_deref().cloned(),
            trusted_host_key: None,
        }
    }

    /// Save `settings` as the connection, its secrets encrypted.
    pub async fn save_settings(&mut self, settings: &ConnectionSettings) -> laravel::Result<()> {
        update!(self {
            driver_id: settings.driver,
            host: settings.host.clone(),
            port: settings.port.clone(),
            username: settings.username.clone(),
            password: settings.password.clone(),
            database: settings.database.clone(),
            ssh: settings.ssh.clone(),
        })
        .await?;

        Ok(())
    }

    /// The address of the database, its password masked.
    pub fn connection_string(&self) -> String {
        self.settings().connection_string()
    }

    /// The tables of the project's database, with whether its agent may read them. A table kept from the agent is
    /// left out of its clones too.
    pub async fn tables_info(
        &self,
        database: &DatabaseManager,
        tunnels: &Tunnels,
    ) -> Result<Vec<TableInfo>, ConnectionError> {
        let disabled = self.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);
        let tables = self.settings().tables(database, tunnels).await?;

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
        if self.driver_id == Driver::Sqlite {
            ConnectionLocation::Local
        } else if self.ssh.is_some() {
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

/// How long a server of this machine has to answer at 127.0.0.1 before `localhost` is left to the system.
const LOCAL_ANSWER: std::time::Duration = std::time::Duration::from_millis(300);

/// The connection to a project's database, as typed in its form or read from its saved configuration.
#[derive(Clone, Debug)]
pub struct ConnectionSettings {
    pub driver: Driver,
    pub host: Option<String>,
    pub port: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub database: String,
    /// The SSH server in front of the database: the host and port above are then those the server reaches.
    pub ssh: Option<SshSettings>,
    /// The fingerprint of the SSH server's key, once the user trusted a server met for the first time.
    pub trusted_host_key: Option<String>,
}

/// Why the database could not be reached.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionError {
    /// A server of the way to the database is met for the first time: the user may trust its key, by its fingerprint.
    #[error("The authenticity of the SSH server {server} can't be established: its key fingerprint is {fingerprint}.")]
    UnknownHostKey { server: String, fingerprint: String },
    /// The reason the database, the SSH server or the network gave, shown as is.
    #[error("{0}")]
    Failed(String),
}

impl From<TunnelError> for ConnectionError {
    fn from(error: TunnelError) -> Self {
        match error {
            TunnelError::UnknownHostKey { server, fingerprint } => Self::UnknownHostKey { server, fingerprint },
            TunnelError::Failed(message) => Self::Failed(message),
        }
    }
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
    fn connection_config(&self) -> ConnectionConfig {
        let config = match self.driver {
            Driver::Sqlite => ConnectionConfig::sqlite(self.sqlite_options()),
            Driver::Pgsql => ConnectionConfig::postgres(self.postgres_options()),
            Driver::Mysql => ConnectionConfig::mysql(self.mysql_options()),
            Driver::Mariadb => ConnectionConfig::mariadb(self.mysql_options()),
        };

        config.acquire_timeout(CONNECTION_TIMEOUT.seconds())
    }

    /// The same settings, reaching the database at the local port of its SSH tunnel when it has one.
    pub fn through(&self, forwarded: Option<u16>) -> Self {
        match forwarded {
            Some(port) => Self {
                host: Some("127.0.0.1".to_owned()),
                port: Some(port.to_string()),
                ..self.clone()
            },
            None => self.clone(),
        }
    }

    /// The same settings, reaching the database where it answers: at the local port of its SSH tunnel when it has one,
    /// opened if need be, or at the address of this machine.
    pub async fn reached(&self, tunnels: &Tunnels) -> Result<Self, ConnectionError> {
        let target = self.through(self.forward(tunnels).await?);

        if cfg!(windows) && target.driver != Driver::Sqlite {
            Ok(target.at_local_address().await)
        } else {
            Ok(target)
        }
    }

    /// `localhost` as 127.0.0.1, when the server answers there. Windows tries ::1 first, and takes two seconds to give
    /// up on it for a server that does not listen to it, at each connection.
    async fn at_local_address(self) -> Self {
        const LOCAL: std::net::Ipv4Addr = std::net::Ipv4Addr::LOCALHOST;

        let is_local = self
            .host
            .as_deref()
            .is_some_and(|host| host.trim().eq_ignore_ascii_case("localhost"));
        let port = self.port().unwrap_or(self.default_port());

        if is_local
            && let Ok(Ok(_)) = tokio::time::timeout(LOCAL_ANSWER, tokio::net::TcpStream::connect((LOCAL, port))).await
        {
            Self {
                host: Some(LOCAL.to_string()),
                ..self
            }
        } else {
            self
        }
    }

    /// The local port of the SSH tunnel to the database, once it is open; `None` without a tunnel. A SQLite file is
    /// always on this machine.
    pub async fn forward(&self, tunnels: &Tunnels) -> Result<Option<u16>, ConnectionError> {
        let Some(ssh) = self.ssh.as_ref().filter(|_| self.driver != Driver::Sqlite) else {
            return Ok(None);
        };
        let host = self
            .host
            .as_deref()
            .filter(|host| !host.trim().is_empty())
            .unwrap_or("127.0.0.1");
        let port = tunnels
            .forward(
                ssh,
                host,
                self.port().unwrap_or(self.default_port()),
                self.trusted_host_key.as_deref(),
            )
            .await?;

        Ok(Some(port))
    }

    pub fn sqlite_options(&self) -> SqliteConnectOptions {
        SqliteConnectOptions::new()
            .filename(&self.database)
            .create_if_missing(false)
    }

    pub fn postgres_options(&self) -> PgConnectOptions {
        let mut options = PgConnectOptions::new()
            .host(self.host.as_deref().unwrap_or("127.0.0.1"))
            .username(self.username.as_deref().unwrap_or_default())
            .password(self.password.as_deref().unwrap_or_default())
            .database(&self.database);

        if let Some(port) = self.port() {
            options = options.port(port);
        }

        options
    }

    /// Reach the database once, then close the connection. The error is the driver's own message, shown as is.
    pub async fn test(&self, database: &DatabaseManager, tunnels: &Tunnels) -> Result<(), ConnectionError> {
        let connection = self.connect(database, tunnels).await?;
        let answer = connection.server_version().await;

        connection.close().await;

        answer
            .map(|_| ())
            .map_err(|error| ConnectionError::Failed(root_cause(&error)))
    }

    /// The tables of the database with their number of columns, by name. One query for them all, rather than one per
    /// table, so that a remote database answers quickly.
    pub async fn tables(
        &self,
        database: &DatabaseManager,
        tunnels: &Tunnels,
    ) -> Result<Vec<TableColumns>, ConnectionError> {
        let connection = self.connect(database, tunnels).await?;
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

        tables.map_err(|error| ConnectionError::Failed(root_cause(&error)))
    }

    /// A connection to the database, through its SSH tunnel when it has one.
    pub async fn connect(
        &self,
        database: &DatabaseManager,
        tunnels: &Tunnels,
    ) -> Result<AnyConnection, ConnectionError> {
        let target = self.reached(tunnels).await?;

        // The connections of the pool take the TLS the server was found to work with.
        if matches!(target.driver, Driver::Mysql | Driver::Mariadb) && !target.knows_tls() {
            let timeout = std::time::Duration::from_secs(CONNECTION_TIMEOUT.unsigned_abs());

            match tokio::time::timeout(timeout, target.connect_mysql(target.mysql_options())).await {
                Ok(Ok(connection)) => {
                    let _ = connection.close().await;
                }
                Ok(Err(_)) => {}
                Err(_) => return Err(ConnectionError::Failed("Connection timed out".to_owned())),
            }
        }

        database
            .connect(target.connection_config())
            .map_err(|error| ConnectionError::Failed(root_cause(&error)))
    }

    /// Whether both settings sign in to the same server as the same user, through the same SSH server if any: the
    /// database may differ.
    pub fn is_same_server(&self, other: &ConnectionSettings) -> bool {
        let ssh = |settings: &ConnectionSettings| {
            settings
                .ssh
                .as_ref()
                .map(|ssh| (ssh.host.to_lowercase(), ssh.port.unwrap_or(22), ssh.user.clone()))
        };

        self.driver != Driver::Sqlite
            && other.driver != Driver::Sqlite
            && self.normalized_host() == other.normalized_host()
            && self.port().unwrap_or(self.default_port()) == other.port().unwrap_or(other.default_port())
            && self.username.as_deref().map(str::trim) == other.username.as_deref().map(str::trim)
            && ssh(self) == ssh(other)
    }

    /// The host, this machine being always 127.0.0.1 and the case ignored.
    pub fn normalized_host(&self) -> String {
        match self.host.as_deref().map(str::trim) {
            Some("localhost") | Some("") | None => "127.0.0.1".to_owned(),
            Some(host) => host.to_lowercase(),
        }
    }

    pub fn default_port(&self) -> u16 {
        match self.driver {
            Driver::Pgsql => 5432,
            _ => 3306,
        }
    }

    pub fn port(&self) -> Option<u16> {
        self.port.as_deref().and_then(|port| port.trim().parse().ok())
    }

    pub fn mysql_options(&self) -> MySqlConnectOptions {
        let mut options = MySqlConnectOptions::new()
            .host(self.host.as_deref().unwrap_or("127.0.0.1"))
            .username(self.username.as_deref().unwrap_or_default())
            .password(self.password.as_deref().unwrap_or_default())
            .database(&self.database);

        if let Some(port) = self.port() {
            options = options.port(port);
        }

        let without_tls = MYSQL_TLS
            .lock()
            .is_ok_and(|known| known.get(&self.server_key()) == Some(&false));

        if without_tls {
            options = options.ssl_mode(MySqlSslMode::Disabled);
        }

        options
    }

    /// A connection to a MySQL or MariaDB server. When its TLS fails, as MySQL 5.7's does with the TLS of opendb, it is
    /// reached without TLS, as MySQL's preferred mode does, and remembered so.
    pub async fn connect_mysql(&self, options: MySqlConnectOptions) -> Result<MySqlConnection, sqlx::Error> {
        let error = match options.connect().await {
            Ok(connection) => {
                self.remember_tls(true);
                return Ok(connection);
            }
            // A refused password or a missing database aren't the TLS's doing.
            Err(error @ sqlx::Error::Database(_)) => return Err(error),
            Err(error) => error,
        };

        match options.ssl_mode(MySqlSslMode::Disabled).connect().await {
            Ok(connection) => {
                self.remember_tls(false);
                Ok(connection)
            }
            Err(_) => Err(error),
        }
    }

    /// Whether the TLS of the server works, once a connection told it.
    fn remember_tls(&self, works: bool) {
        if let Ok(mut known) = MYSQL_TLS.lock() {
            known.insert(self.server_key(), works);
        }
    }

    fn knows_tls(&self) -> bool {
        MYSQL_TLS
            .lock()
            .is_ok_and(|known| known.contains_key(&self.server_key()))
    }

    fn server_key(&self) -> String {
        format!(
            "{}:{}",
            self.normalized_host(),
            self.port().unwrap_or(self.default_port())
        )
    }
}

/// Whether the TLS of each MySQL or MariaDB server works, by host and port, once a connection told it.
static MYSQL_TLS: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(Mutex::default);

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
