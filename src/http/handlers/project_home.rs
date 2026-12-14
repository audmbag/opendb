//! The page of a project, and leaving it.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::validation::invalid;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::ai::answers::Answers;
use crate::http::handlers::home::{self, ConnectionSummary};
use crate::http::handlers::sql_editor::body;
use crate::models::{DriverConfig, Project, ProjectPolicy, ProjectStatus, User};
use crate::query_console::running::RunningQueries;
use crate::ssh::{SshAuth, Tunnels};
use crate::tables::{Browser, Schemas};

/// The most runs of the SQL editor a page can ask to stop when it leaves the project.
const MAX_RUNS: usize = 50;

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

impl ProjectConnection {
    /// The connection without where the server of the database is nor the account it is reached with, its SSH tunnel
    /// included: only who manages the project needs them.
    fn without_address(self) -> Self {
        Self {
            summary: self.summary.without_address(),
            host: None,
            port: None,
            username: None,
            ssh: None,
            ..self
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

/// The project as its pages show it, with its saved connection: its address and its SSH tunnel only for who manages
/// the project. A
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
        let connection = ProjectConnection::from(config);

        if manages {
            connection
        } else {
            connection.without_address()
        }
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

#[derive(Deserialize)]
struct DisconnectInput {
    /// The runs of the SQL editor the page still waits for.
    #[serde(default)]
    runs: Vec<String>,
}

/// Leave the project for the list of the projects, stopping what the user left in progress: the answers of the agent
/// and the runs of the SQL editor, interrupted as its Stop button does. The SSH tunnels close by themselves once no
/// connection uses them.
pub async fn disconnect(
    project: Project,
    Authenticated(user): Authenticated<User>,
    answers: Inject<Answers>,
    running: Inject<RunningQueries>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Redirect> {
    let mut input: DisconnectInput = body(&request)?;

    if input.runs.len() > MAX_RUNS {
        invalid!(runs => json!({ "key": "validation.max.array", "params": { "max": MAX_RUNS } }).to_string());
    }

    input.runs.retain(|run_id| !run_id.is_empty() && run_id.len() <= 64);
    input.runs.sort_unstable();
    input.runs.dedup();

    answers.cancel_in_project(project.id, user.id);
    stop_runs(&project, &input.runs, &running, &tunnels, &schemas).await;

    Ok(redirect!(home::show))
}

/// A run already over, or on an engine that cannot interrupt a query, is left as it is; so is every run when the
/// database cannot be reached any more, since they end on their own.
async fn stop_runs(project: &Project, runs: &[String], running: &RunningQueries, tunnels: &Tunnels, schemas: &Schemas) {
    if runs.is_empty() {
        return;
    }

    let Ok(config) = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await
    else {
        return;
    };
    let Ok(mut browser) = Browser::open(&config, tunnels, schemas, false).await else {
        return;
    };

    for run_id in runs {
        let _ = running.cancel(project.id, run_id, &mut browser.database).await;
    }

    browser.close().await;
}
