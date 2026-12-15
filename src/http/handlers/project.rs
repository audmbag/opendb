use std::path::Path;

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::db::{self, DatabaseManager};
use laravel::http::{Json, NoContent};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::process::Process;
use laravel::str::Ulid;
use laravel::time::Timestamp;
use laravel::validation::{InvalidInput, invalid};
use serde::Serialize;
use serde_json::{Value, json};

use crate::http::handlers::driver_config::ConnectionInput;
use crate::http::handlers::home::ConnectionSummary;
use crate::models::{ConnectionError, DriverConfig, Project, ProjectPolicy, ProjectStatus, User};
use crate::privileges::PrivilegeSet;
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

/// The name of the project, typed again to confirm its deletion.
#[laravel::input]
#[validate(authenticated)]
pub struct ProjectDeletion {
    #[validate(required.message("requests.project_deletion.required"))]
    pub name: String,
}

/// A project as the command palette lists it to open one of them, without the secrets of its connection.
#[derive(Serialize)]
pub struct ProjectChoice {
    id: Ulid,
    name: String,
    description: Option<String>,
    path: String,
    created_at: Timestamp,
    driver_config: Option<ConnectionSummary>,
}

impl From<Project> for ProjectChoice {
    fn from(project: Project) -> Self {
        let driver_config = project.driver_config.as_ref().map(ConnectionSummary::from);

        ProjectChoice {
            id: project.id,
            name: project.name,
            description: project.description,
            path: project.path,
            created_at: project.created_at,
            driver_config,
        }
    }
}

/// Every project the user may open, the latest first, loaded by the command palette when it shows them.
pub async fn index(user: Authenticated<User>) -> laravel::Result<Json<Value>> {
    let privileges = PrivilegeSet::of(&user).await?;
    let projects = Project::query()
        .filter(Project::is_not_draft())
        .scope(|query| Project::accessible_by(query, &privileges))
        .with(Project::driver_config)
        .order_by(Project::created_at.desc())
        .get()
        .await?;
    let projects: Vec<ProjectChoice> = projects.into_iter().map(ProjectChoice::from).collect();

    Ok(Json(json!({ "data": projects })))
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

    // A draft is completed by who may manage it, a new project made by who holds CREATE PROJECT.
    match &draft {
        Some(draft) => user.authorize(ProjectPolicy::update, draft).await?,
        None => user.authorize(ProjectPolicy::create, ()).await?,
    }

    check_info(&input, draft.as_ref().map(|draft| draft.id)).await?;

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
    Authenticated(user): Authenticated<User>,
    database: Inject<DatabaseManager>,
    tunnels: Inject<Tunnels>,
    input: Valid<ConnectionInput>,
) -> laravel::Result<Json<Value>> {
    let settings = input.settings(&user).await?;

    match settings.test(&database, &tunnels).await {
        Ok(()) => {}
        Err(ConnectionError::UnknownHostKey { server, fingerprint }) => {
            invalid!(hostKey => fingerprint, hostKeyServer => server)
        }
        Err(error) => invalid!(connectionFailed => error.to_string()),
    }

    let existing = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?;
    let config = match existing {
        Some(mut config) => {
            config.save_settings(&settings).await?;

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

/// The name of a project is its own among the projects, `except` the one being changed; its folder must exist, and the
/// application must be able to write in it. Every error is given at once.
pub async fn check_info(input: &ProjectInfo, except: Option<Ulid>) -> laravel::Result<()> {
    let mut errors = InvalidInput::new();
    let mut same_name = Project::query().filter(Project::name.eq(&input.name));

    if let Some(except) = except {
        same_name = same_name.filter(Project::id.ne(except));
    }

    if same_name.count().await? > 0 {
        errors.add("name", "validation.unique");
    }

    if !is_writable_directory(&input.path) {
        errors.add("path", "requests.writable_directory");
    }

    match errors.is_empty() {
        true => Ok(()),
        false => Err(errors.into()),
    }
}

/// Delete the project and its connection, once its name is typed again: its folder stays on the disk. The list of the
/// projects opens, from it or from the settings of the deleted project.
pub async fn destroy(project: Project, input: Valid<ProjectDeletion>) -> laravel::Result<Redirect> {
    delete_project(project, &input).await?;

    Ok(redirect!(crate::http::handlers::home::show))
}

/// Delete the project and its connection once its name is typed again; its folder stays on the disk.
pub async fn delete_project(project: Project, input: &ProjectDeletion) -> laravel::Result<()> {
    if input.name != project.name {
        invalid!(name => "requests.project_deletion.in");
    }

    project.delete().await?;

    Ok(())
}

/// Open the folder of the project in the file explorer of the system, on the machine opendb runs on.
pub async fn open_folder(project: Project) -> laravel::Result<NoContent> {
    let failed = |key: &str, error: Option<String>| {
        json!({ "key": key, "params": { "path": project.path, "error": error.unwrap_or_default() } }).to_string()
    };
    let Ok(folder) = std::fs::canonicalize(&project.path).map(|path| path.to_string_lossy().into_owned()) else {
        invalid!(folder => failed("files.errors.missing_folder", None));
    };

    if !Path::new(&folder).is_dir() {
        invalid!(folder => failed("files.errors.missing_folder", None));
    }

    let explorer = match std::env::consts::OS {
        "windows" => "explorer",
        "macos" => "open",
        _ => "xdg-open",
    };

    match Process::new([explorer, folder.as_str()])
        .timeout(15.seconds())
        .run()
        .await
    {
        // The Windows explorer exits with a code other than 0 even when it opens.
        Ok(result) if result.successful() || explorer == "explorer" => Ok(NoContent),
        Ok(result) => {
            invalid!(folder => failed("files.errors.open_folder", Some(result.error_output().trim().to_owned())))
        }
        Err(error) => invalid!(folder => failed("files.errors.open_folder", Some(error.to_string()))),
    }
}

/// The folder of a project must exist, and the application must be able to write in it.
fn is_writable_directory(path: &str) -> bool {
    std::fs::metadata(Path::new(path)).is_ok_and(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
}
