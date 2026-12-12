//! The page of a project, and leaving it.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::str::Ulid;
use serde::Serialize;

use crate::ai::answers::Answers;
use crate::http::handlers::home::{self, ConnectionSummary};
use crate::models::{DriverConfig, Project, ProjectPolicy, ProjectStatus, User};
use crate::ssh::SshAuth;

/// A project as its pages show it: its connection without its password nor the secrets of its SSH tunnel.
#[derive(Serialize)]
pub struct ProjectPage {
    id: Ulid,
    name: String,
    description: Option<String>,
    path: String,
    status: ProjectStatus,
    driver_config: Option<ProjectConnection>,
}

/// The connection of the project, with where its database is for the status bar, and what its settings show to
/// change it.
#[derive(Serialize)]
struct ProjectConnection {
    #[serde(flatten)]
    summary: ConnectionSummary,
    host: Option<String>,
    port: Option<String>,
    username: Option<String>,
    database: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ssh: Option<SshSummary>,
}

/// The SSH tunnel of the connection, without its passphrase nor its password: the path of a key file is no secret.
#[derive(Serialize)]
struct SshSummary {
    host: String,
    port: Option<u16>,
    user: String,
    auth: SshAuth,
    id_file: Option<String>,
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
            ssh: settings.ssh.map(|ssh| SshSummary {
                host: ssh.host,
                port: ssh.port,
                user: ssh.user,
                auth: ssh.auth,
                id_file: ssh.id_file,
            }),
        }
    }
}

/// The home page of a project, where its chat will start. A draft has no page until its connection is saved.
pub async fn show(project: Project, Authenticated(user): Authenticated<User>) -> laravel::Result<Page> {
    let (project, _) = project_page(project, &user).await?;

    Ok(inertia::render(
        "projects/conversation/home",
        props! { "project" => project },
    ))
}

/// The project as its pages show it, with its saved connection: its SSH tunnel only for who manages the project. A
/// draft has no page until its connection is saved.
pub async fn project_page(project: Project, user: &User) -> laravel::Result<(ProjectPage, Option<DriverConfig>)> {
    if project.status == ProjectStatus::Draft {
        return Err(laravel::abort(404));
    }

    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?;
    let manages = user.can(ProjectPolicy::update, &project).await?;
    let connection = config.as_ref().map(|config| {
        let mut connection = ProjectConnection::from(config);

        if !manages {
            connection.ssh = None;
        }

        connection
    });

    Ok((
        ProjectPage {
            id: project.id,
            name: project.name,
            description: project.description,
            path: project.path,
            status: project.status,
            driver_config: connection,
        },
        config,
    ))
}

/// Leave the project for the list of the projects, stopping the answers of the agent the user was waiting for. The SSH
/// tunnels close by themselves once no connection uses them.
pub async fn disconnect(
    project: Project,
    Authenticated(user): Authenticated<User>,
    answers: Inject<Answers>,
) -> Redirect {
    answers.cancel_in_project(project.id, user.id);

    redirect!(home::show)
}
