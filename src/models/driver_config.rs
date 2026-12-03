use laravel::crypt::Encrypted;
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
    /// The address of the database, its password masked.
    pub fn connection_string(&self) -> String {
        let database = self.database.as_deref().map_or("", String::as_str);

        if self.driver_id == Driver::Sqlite {
            return format!("sqlite://{database}");
        }

        let scheme = self.driver_id.id();
        let username = self.username.as_deref().map_or("", String::as_str);
        let host = self.host.as_deref().map_or("", String::as_str);
        let port = self.port.as_deref().unwrap_or_default();

        format!("{scheme}://{username}:[password]@{host}:{port}/{database}")
    }

    pub fn connection_location(&self) -> ConnectionLocation {
        let has_ssh = self
            .ssh
            .as_deref()
            .is_some_and(|ssh| !ssh.is_null() && ssh != &serde_json::json!({}));
        let host = self.host.as_deref().map_or("", String::as_str).trim().to_lowercase();

        if self.driver_id == Driver::Sqlite {
            ConnectionLocation::Local
        } else if has_ssh {
            ConnectionLocation::Ssh
        } else if is_local_host(&host) {
            ConnectionLocation::Local
        } else {
            ConnectionLocation::Remote
        }
    }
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
