use std::path::Path;

use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::http::Json;
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{ConnectionSettings, Driver};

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
}

impl ConnectionInput {
    /// The settings to connect with, once a SQLite file is known to exist: a test never creates one.
    pub fn settings(&self) -> laravel::Result<ConnectionSettings> {
        let is_sqlite = self.driver_id == Driver::Sqlite;

        if is_sqlite && !Path::new(&self.database).is_file() {
            invalid!(database => "requests.writable_file");
        }

        let server_field = |value: &Option<String>| if is_sqlite { None } else { value.clone() };

        Ok(ConnectionSettings {
            driver: self.driver_id,
            host: server_field(&self.host),
            port: server_field(&self.port),
            username: server_field(&self.username),
            password: server_field(&self.password),
            database: self.database.clone(),
        })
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
}

/// Reach the database of the form without saving anything: its failure is an answer, not a validation error.
pub async fn test_connection(
    database: Inject<DatabaseManager>,
    input: Valid<ConnectionInput>,
) -> laravel::Result<Json<ConnectionTestResult>> {
    let settings = input.settings()?;
    let tested = settings.test(&database).await;

    Ok(Json(ConnectionTestResult {
        success: tested.is_ok(),
        message: tested.err().unwrap_or_else(|| "projects.messages.connected".to_owned()),
        connection: settings.connection_string(),
        will_create_database: false,
    }))
}
