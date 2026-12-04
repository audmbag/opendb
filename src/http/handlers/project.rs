use std::path::Path;

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::db::{self, DatabaseManager};
use laravel::http::Json;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::validation::{InvalidInput, invalid};
use serde_json::{Value, json};

use crate::http::handlers::driver_config::ConnectionInput;
use crate::models::{ConnectionError, DriverConfig, Project, ProjectStatus, User};
use crate::ssh::Tunnels;

/// The first step of a new project. Sent again when the user comes back to it, with the `id` of the draft.
#[laravel::input]
#[validate(authenticated)]
pub struct ProjectInfo {
    pub id: Option<String>,
    #[validate(required.message("validation.required"))]
    pub name: String,
    #[validate(required.message("validation.required"))]
    pub description: String,
    #[validate(required.message("validation.required"))]
    pub path: String,
}

/// The tables the agent may not read, chosen at the last step of a new project.
#[laravel::input]
#[validate(authenticated)]
pub struct TableInfos {
    #[serde(rename = "agentDisabled", default)]
    pub agent_disabled: Vec<String>,
}

/// Save the first step as a draft, or change the draft the user came back to.
pub async fn store_infos(user: Authenticated<User>, input: Valid<ProjectInfo>) -> laravel::Result<Json<Project>> {
    let draft = match input.id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => {
            let id: Ulid = id.parse().map_err(|_| laravel::abort(404))?;

            Some(Project::query().find_or_fail(id).await?)
        }
        None => None,
    };

    let mut errors = InvalidInput::new();
    let mut same_name = Project::query().filter(Project::name.eq(&input.name));

    if let Some(draft) = &draft {
        same_name = same_name.filter(Project::id.ne(draft.id));
    }

    if same_name.count().await? > 0 {
        errors.add("name", "validation.unique");
    }

    if !is_writable_directory(&input.path) {
        errors.add("path", "requests.writable_directory");
    }

    if !errors.is_empty() {
        return Err(errors.into());
    }

    let ProjectInfo {
        name,
        description,
        path,
        ..
    } = input.into_inner();

    let project = match draft {
        Some(mut draft) => {
            update!(draft {
                name,
                description: Some(description),
                path
            })
            .await?;

            draft
        }
        None => {
            create!(Project {
                user_id: user.id,
                name,
                description: Some(description),
                path,
            })
            .await?
        }
    };

    Ok(Json(project))
}

/// Save the connection of the draft once its database answers.
pub async fn store_driver_config(
    project: Project,
    database: Inject<DatabaseManager>,
    tunnels: Inject<Tunnels>,
    input: Valid<ConnectionInput>,
) -> laravel::Result<Json<Value>> {
    let settings = input.settings()?;

    match settings.test(&database, &tunnels).await {
        Ok(()) => {}
        Err(ConnectionError::UnknownHostKey { fingerprint }) => invalid!(hostKey => fingerprint),
        Err(error) => invalid!(connectionFailed => error.to_string()),
    }

    let existing = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?;
    let config = match existing {
        Some(mut config) => {
            update!(config {
                driver_id: settings.driver,
                host: settings.host.clone(),
                port: settings.port.clone(),
                username: settings.username.clone(),
                password: settings.password.clone(),
                database: settings.database.clone(),
                ssh: settings.ssh.clone(),
            })
            .await?;

            config
        }
        None => {
            create!(DriverConfig {
                project_id: project.id,
                driver_id: settings.driver,
                host: settings.host.clone(),
                port: settings.port.clone(),
                username: settings.username.clone(),
                password: settings.password.clone(),
                database: settings.database.clone(),
                ssh: settings.ssh.clone(),
            })
            .await?
        }
    };

    Ok(Json(json!({
        "driverConfig": {
            "id": config.id,
            "driver_id": settings.driver,
            "host": settings.host,
            "port": settings.port,
            "username": settings.username,
            "password": settings.password,
            "database": settings.database,
            "ssh": settings.ssh,
            "connection_string": settings.connection_string(),
        }
    })))
}

/// The last step: the tables kept from the agent are saved, and the draft becomes a project.
pub async fn save_table_infos(mut project: Project, input: Valid<TableInfos>) -> laravel::Result<Json<Project>> {
    let mut config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let disabled_tables = input.into_inner().agent_disabled;

    db::transaction(async |_| {
        update!(config { disabled_tables }).await?;

        update!(project {
            status: ProjectStatus::Active
        })
        .await
    })
    .await?;

    Ok(Json(project))
}

/// The folder of a project must exist, and the application must be able to write in it.
fn is_writable_directory(path: &str) -> bool {
    std::fs::metadata(Path::new(path)).is_ok_and(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
}
