use std::path::Path;

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::http::Json;
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::validation::{Rule, Rules, ValidatesRequest, invalid};
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{ConnectionError, ConnectionSettings, Driver, DriverConfig, Project, ProjectPolicy, User};
use crate::ssh::{SshAuth, SshSettings, Tunnels};
use crate::tables::Schemas;

/// The connection typed in a project's form, the fields of a server left out for a SQLite file.
///
/// The form of a saved connection names its project in `from_id`: the page never receives the secrets, so a password
/// left empty keeps the saved one, as long as it still goes to the same server.
#[laravel::input]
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
    /// Required by [`ConnectionInput::rules`], unless the saved one may be kept.
    pub password: Option<String>,
    #[validate(required.message("validation.required"))]
    pub database: String,
    pub ssh: Option<SshInput>,
    /// The project whose saved secrets fill those left empty.
    pub from_id: Option<String>,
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
    /// Required when the server is signed in to with a password, unless the saved one may be kept.
    pub password: Option<String>,
    /// The fingerprint of the server's key, once the user trusted a server met for the first time.
    pub trusted_key: Option<String>,
}

impl ValidatesRequest for ConnectionInput {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, _request: &Request, rules: Rules) -> laravel::Result<Rules> {
        Ok(self.password_rules(rules, "password"))
    }
}

impl ConnectionInput {
    /// The password of a server is required, unless the form keeps a saved one: `field` is where the input puts it.
    pub fn password_rules(&self, rules: Rules, field: &str) -> Rules {
        match self.driver_id != Driver::Sqlite && self.from_id.is_none() {
            true => rules.field(field, [Rule::required().message("validation.required")]),
            false => rules,
        }
    }

    /// The settings to connect with, the secrets left empty taken from the project named by `from_id`, when the user
    /// manages it: the secrets of another project are not theirs to use.
    pub async fn settings(&self, user: &User) -> laravel::Result<ConnectionSettings> {
        let project = match self.from_id.as_deref().and_then(|id| id.parse::<Ulid>().ok()) {
            Some(project_id) => Project::find(project_id).await?,
            None => None,
        };
        let saved = match project {
            Some(project) if user.can(ProjectPolicy::update, &project).await? => DriverConfig::query()
                .filter(DriverConfig::project_id.eq(project.id))
                .first()
                .await?
                .map(|config| config.settings()),
            _ => None,
        };

        self.settings_keeping(saved.as_ref())
    }

    /// The settings to connect with, once a SQLite file is known to exist, or its folder writable when it is to be
    /// created. A secret left empty is taken from `saved` when the connection still reaches the same server: sent
    /// elsewhere, it would give the saved password away.
    pub fn settings_keeping(&self, saved: Option<&ConnectionSettings>) -> laravel::Result<ConnectionSettings> {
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
            Some(ssh) if !is_sqlite => Some(ssh.settings(saved.and_then(|saved| saved.ssh.as_ref()))?),
            _ => None,
        };
        let mut settings = ConnectionSettings {
            driver: self.driver_id,
            host: server_field(&self.host),
            port: server_field(&self.port),
            username: server_field(&self.username),
            password: server_field(&self.password).filter(|password| !password.is_empty()),
            database: self.database.clone(),
            ssh,
            trusted_host_key: self.ssh.as_ref().and_then(|ssh| ssh.trusted_key.clone()),
        };

        if !is_sqlite && settings.password.is_none() {
            match saved.filter(|saved| saved.is_same_server(&settings)) {
                Some(saved) if saved.password.is_some() => settings.password = saved.password.clone(),
                _ => invalid!(password => "validation.required"),
            }
        }

        Ok(settings)
    }

    pub fn creates_database(&self) -> bool {
        self.create_database_if_not_exists.unwrap_or(false)
    }
}

fn is_writable_directory(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
}

impl SshInput {
    /// Only the secrets of the chosen way to sign in are kept. A key file may start with `~`, the home folder. A secret
    /// left empty is taken from `saved` when it signs in to the same server the same way.
    fn settings(&self, saved: Option<&SshSettings>) -> laravel::Result<SshSettings> {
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

        let mut settings = SshSettings {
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
                SshAuth::Password => self.password.clone().filter(|password| !password.is_empty()),
                _ => None,
            },
        };
        let same = saved.filter(|saved| saved.is_same_sign_in(&settings));

        if settings.auth == SshAuth::Key && settings.passphrase.is_none() {
            settings.passphrase = same.and_then(|saved| saved.passphrase.clone());
        }

        if settings.auth == SshAuth::Password && settings.password.is_none() {
            match same.and_then(|saved| saved.password.clone()) {
                Some(password) => settings.password = Some(password),
                None => invalid!("ssh.password" => "validation.required"),
            }
        }

        Ok(settings)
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
    /// That server, by its host and port: a jump host may be the one met.
    #[serde(skip_serializing_if = "Option::is_none")]
    host_key_server: Option<String>,
}

/// Reach the saved database of a project again: its secrets never leave the server, unlike opendb, which sent them to
/// the page to test them. Its address is only told to who manages the project, the others read its database.
pub async fn test_saved(
    project: Project,
    Authenticated(user): Authenticated<User>,
    database: Inject<DatabaseManager>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<ConnectionTestResult>> {
    let manages = user.can(ProjectPolicy::update, &project).await?;
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let settings = config.settings();

    schemas.forget(&config);

    let tested = settings.test(&database, &tunnels).await;

    Ok(Json(ConnectionTestResult {
        success: tested.is_ok(),
        message: match &tested {
            Ok(()) => "projects.messages.connected".to_owned(),
            Err(error) => error.to_string(),
        },
        connection: if manages {
            settings.connection_string()
        } else {
            settings.database.clone()
        },
        will_create_database: false,
        host_key: None,
        host_key_server: None,
    }))
}

/// Reach the database of the form without saving anything: its failure is an answer, not a validation error.
pub async fn test_connection(
    Authenticated(user): Authenticated<User>,
    database: Inject<DatabaseManager>,
    tunnels: Inject<Tunnels>,
    input: Valid<ConnectionInput>,
) -> laravel::Result<Json<ConnectionTestResult>> {
    let settings = input.settings(&user).await?;

    // A database to create only needs its server to answer.
    let (tested, will_create_database) = match input.creates_database() {
        true => match crate::cloning::connection::database_exists(&settings, &tunnels).await {
            Ok(exists) => (Ok(()), !exists),
            Err(error) => (Err(error), false),
        },
        false => (settings.test(&database, &tunnels).await, false),
    };

    let (host_key, host_key_server) = match &tested {
        Err(ConnectionError::UnknownHostKey { server, fingerprint }) => {
            (Some(fingerprint.clone()), Some(server.clone()))
        }
        _ => (None, None),
    };

    Ok(Json(ConnectionTestResult {
        success: tested.is_ok(),
        message: match &tested {
            Ok(()) => "projects.messages.connected".to_owned(),
            Err(error) => error.to_string(),
        },
        connection: settings.connection_string(),
        will_create_database,
        host_key,
        host_key_server,
    }))
}
