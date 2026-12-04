//! The page of a project, and leaving it.

use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::str::Ulid;
use serde::Serialize;

use crate::http::handlers::home::{self, ConnectionSummary};
use crate::models::{DriverConfig, Project, ProjectStatus};

/// A project as its pages show it: its connection without its password nor the secrets of its SSH tunnel.
#[derive(Serialize)]
struct ProjectPage {
    id: Ulid,
    name: String,
    description: Option<String>,
    path: String,
    status: ProjectStatus,
    driver_config: Option<ProjectConnection>,
}

/// The connection of the project, with where its database is for the status bar.
#[derive(Serialize)]
struct ProjectConnection {
    #[serde(flatten)]
    summary: ConnectionSummary,
    host: Option<String>,
    port: Option<String>,
    username: Option<String>,
    database: String,
}

impl From<&DriverConfig> for ProjectConnection {
    fn from(config: &DriverConfig) -> Self {
        let settings = config.settings();

        Self {
            summary: ConnectionSummary::from(config),
            host: settings.host,
            port: settings.port,
            username: settings.username,
            database: settings.database,
        }
    }
}

/// The home page of a project, where its chat will start. A draft has no page until its connection is saved.
pub async fn show(project: Project) -> laravel::Result<Page> {
    if project.status == ProjectStatus::Draft {
        return Err(laravel::abort(404));
    }

    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?;

    Ok(inertia::render(
        "projects/conversation/home",
        props! {
            "project" => ProjectPage {
                id: project.id,
                name: project.name,
                description: project.description,
                path: project.path,
                status: project.status,
                driver_config: config.as_ref().map(ProjectConnection::from),
            },
        },
    ))
}

/// Leave the project for the list of the projects. Nothing runs on the server for a project yet: the SSH tunnels close
/// by themselves once no connection uses them.
pub async fn disconnect(_project: Project) -> Redirect {
    redirect!(home::show)
}
