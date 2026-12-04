use std::path::Path;

use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::http::Json;
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{ConnectionError, ConnectionSettings, Driver, DriverConfig, Project};
use crate::ssh::{SshAuth, SshSettings, Tunnels};

/// The connection typed in a project's form, the fields of a server left out for a SQLite file. Every user may submit
/// it until the privileges arrive.
#[laravel::input]
#[validate(authenticated)]
pub struct ConnectionInput {
    #[validate(required.message("validation.required"))]
    pub driver_id: Driver,
    #[validate(required_unless(driver_id, "sqlite").message("validation.required"))]
    pub host: Option<String>,
    #[validate(
        required_unless(driver_id, "sqlite").message("validation.required"),
        digits_between(1, 5).message("validation.numeric")
    )]
    pub port: Option<String>,
    #[validate(required_unless(driver_id, "sqlite").message("validation.required"))]
    pub username: Option<String>,
    #[validate(required_unless(driver_id, "sqlite").message("validation.required"))]
    pub password: Option<String>,
    #[validate(required.message("validation.required"))]
    pub database: String,
    pub ssh: Option<SshInput>,
    /// The target of a cloning may not exist yet: it is then created.
    #[serde(default)]
    pub create_database_if_not_exists: Option<bool>,
}

/// The SSH server to reach the database through. It signs in with the user's SSH agent, a key file, or a password.
#[laravel::input]
pub struct SshInput {
    #[validate(required.message("validation.required"))]
    pub host: String,
    #[validate(digits_between(1, 5).message("validation.numeric"))]
    pub port: Option<String>,
    #[validate(required.message("validation.required"))]
    pub user: String,
    #[validate(required.message("validation.required"))]
    pub auth: SshAuth,
    #[validate(required_if(auth, "key").message("validation.required"))]
    pub id_file: Option<String>,
    pub passphrase: Option<String>,
    #[validate(required_if(auth, "password").message("validation.required"))]
    pub password: Option<String>,
    /// The fingerprint of the server's key, once the user trusted a server met for the first time.
    pub trusted_key: Option<String>,
}

impl ConnectionInput {
    /// The settings to connect with, once a SQLite file is known to exist, or its folder writable when it is to be
    /// created.
    pub fn settings(&self) -> laravel::Result<ConnectionSettings> {
        let is_sqlite = self.driver_id == Driver::Sqlite;
        let path = Path::new(&self.database);
        let usable = match self.creates_database() {
            true => path.is_file() || path.parent().is_some_and(is_writable_directory),
            false => path.is_file(),
        };

        if is_sqlite && !usable {
            invalid!(database => "requests.writable_file");
        }

        let server_field = |value: &Option<String>| if is_sqlite { None } else { value.clone() };
        let ssh = match &self.ssh {
            Some(ssh) if !is_sqlite => Some(ssh.settings()?),
            _ => None,
        };

        Ok(ConnectionSettings {
            driver: self.driver_id,
            host: server_field(&self.host),
            port: server_field(&self.port),
            username: server_field(&self.username),
            password: server_field(&self.password),
            database: self.database.clone(),
            ssh,
            trusted_host_key: self.ssh.as_ref().and_then(|ssh| ssh.trusted_key.clone()),
        })
    }
}

impl ConnectionInput {
    pub fn creates_database(&self) -> bool {
        self.create_database_if_not_exists.unwrap_or(false)
    }
}

fn is_writable_directory(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
}

impl SshInput {
    /// Only the secrets of the chosen way to sign in are kept. A key file may start with `~`, the home folder.
    fn settings(&self) -> laravel::Result<SshSettings> {
        let port = match self.port.as_deref().map(str::trim).filter(|port| !port.is_empty()) {
            Some(port) => match port.parse::<u16>() {
                Ok(port) if port > 0 => Some(port),
                _ => invalid!("ssh.port" => "validation.numeric"),
            },
            None => None,
        };
        let id_file = match self.auth {
            SshAuth::Key => self.id_file.as_deref().map(expand_home),
            _ => None,
        };

        if id_file.as_deref().is_some_and(|id_file| !Path::new(id_file).is_file()) {
            invalid!("ssh.id_file" => "requests.file");
        }

        Ok(SshSettings {
            host: self.host.trim().to_owned(),
            port,
            user: self.user.trim().to_owned(),
            auth: self.auth,
            id_file,
            passphrase: match self.auth {
                SshAuth::Key => self.passphrase.clone().filter(|passphrase| !passphrase.is_empty()),
                _ => None,
            },
            password: match self.auth {
                SshAuth::Password => self.password.clone(),
                _ => None,
            },
        })
    }
}

fn expand_home(path: &str) -> String {
    let path = path.trim();
    let home = std::env::home_dir();

    match (path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")), home) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
        _ => path.to_owned(),
    }
}

#[derive(Serialize)]
struct DriverItem {
    id: Driver,
    name: &'static str,
    icon: String,
}

/// The database systems a project may connect to, for the selector of the project form.
pub async fn index() -> Json<Value> {
    let drivers: Vec<DriverItem> = [Driver::Mysql, Driver::Mariadb, Driver::Pgsql, Driver::Sqlite]
        .into_iter()
        .map(|driver| DriverItem {
            id: driver,
            name: driver.name(),
            icon: driver.icon(),
        })
        .collect();

    Json(json!({ "data": drivers }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    success: bool,
    /// A translation key when the database answers, the driver's own error otherwise.
    message: String,
    connection: String,
    will_create_database: bool,
    /// The fingerprint of an SSH server met for the first time, for the user to trust it or not.
    #[serde(skip_serializing_if = "Option::is_none")]
    host_key: Option<String>,
}

/// Reach the saved database of a project again: its secrets never leave the server, unlike opendb, which sent them to
/// the page to test them.
pub async fn test_saved(
    project: Project,
    database: Inject<DatabaseManager>,
    tunnels: Inject<Tunnels>,
) -> laravel::Result<Json<ConnectionTestResult>> {
    let settings = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?
        .settings();
    let tested = settings.test(&database, &tunnels).await;

    Ok(Json(ConnectionTestResult {
        success: tested.is_ok(),
        message: match &tested {
            Ok(()) => "projects.messages.connected".to_owned(),
            Err(error) => error.to_string(),
        },
        connection: settings.connection_string(),
        will_create_database: false,
        host_key: None,
    }))
}

/// Reach the database of the form without saving anything: its failure is an answer, not a validation error.
pub async fn test_connection(
    database: Inject<DatabaseManager>,
    tunnels: Inject<Tunnels>,
    input: Valid<ConnectionInput>,
) -> laravel::Result<Json<ConnectionTestResult>> {
    let settings = input.settings()?;

    // A database to create only needs its server to answer.
    let (tested, will_create_database) = match input.creates_database() {
        true => match crate::cloning::connection::database_exists(&settings, &tunnels).await {
            Ok(exists) => (Ok(()), !exists),
            Err(error) => (Err(error), false),
        },
        false => (settings.test(&database, &tunnels).await, false),
    };

    Ok(Json(ConnectionTestResult {
        success: tested.is_ok(),
        message: match &tested {
            Ok(()) => "projects.messages.connected".to_owned(),
            Err(error) => error.to_string(),
        },
        connection: settings.connection_string(),
        will_create_database,
        host_key: match tested {
            Err(ConnectionError::UnknownHostKey { fingerprint }) => Some(fingerprint),
            _ => None,
        },
    }))
}
