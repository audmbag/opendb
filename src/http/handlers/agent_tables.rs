use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::http::Json;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::models::{DriverConfig, Project};

/// The tables of the project's database, read from the database itself. A database that does not answer is an error
/// of the field `connection`, its reason the driver's own.
pub async fn index(project: Project, database: Inject<DatabaseManager>) -> laravel::Result<Json<Value>> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;

    match config.tables_info(&database).await {
        Ok(tables) => Ok(Json(json!({ "data": tables }))),
        Err(message) => invalid!(connection => message),
    }
}
