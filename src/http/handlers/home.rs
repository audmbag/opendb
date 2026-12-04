use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::str::Ulid;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::models::{ConnectionLocation, Driver, DriverConfig, Project, ProjectStatus, User};

const RECENT_PROJECTS: u64 = 4;

#[laravel::auth::page(home)]
pub async fn show(user: Authenticated<User>) -> laravel::Result<Page> {
    let user = user.clone();

    let project_count = Project::query()
        .filter(Project::is_not_draft())
        .scope(|query| Project::accessible_by(query, &user))
        .count()
        .await?;

    let recent_projects = if project_count > 0 {
        inertia::defer(async move || recent_projects(&user).await)
    } else {
        inertia::Prop::value(Vec::<RecentProject>::new())
    };

    Ok(inertia::render(
        "home",
        props! {
            "projectCount" => project_count,
            "recentProjects" => recent_projects,
        },
    ))
}

async fn recent_projects(user: &User) -> laravel::Result<Vec<RecentProject>> {
    let projects = Project::query()
        .filter(Project::is_not_draft())
        .scope(|query| Project::accessible_by(query, user))
        .with(Project::driver_config)
        .order_by(Project::created_at.desc())
        .limit(RECENT_PROJECTS)
        .get()
        .await?;

    Ok(projects.into_iter().map(RecentProject::from).collect())
}

/// A project as the list of the home page shows it, without the secrets of its connection.
#[derive(Serialize)]
struct RecentProject {
    id: Ulid,
    name: String,
    description: Option<String>,
    path: String,
    status: ProjectStatus,
    created_at: Timestamp,
    updated_at: Timestamp,
    driver_config: Option<ConnectionSummary>,
    /// Whether the user may delete the project: every user, until the privileges arrive.
    can_manage: bool,
}

/// A connection as the list of the projects shows it, without its secrets.
#[derive(Serialize)]
pub struct ConnectionSummary {
    id: u64,
    driver_id: Driver,
    driver: DriverSummary,
    read_only: bool,
    connection_string: String,
    connection_location: ConnectionLocation,
}

#[derive(Serialize)]
struct DriverSummary {
    id: Driver,
    name: &'static str,
    icon: String,
}

impl From<Project> for RecentProject {
    fn from(project: Project) -> Self {
        let driver_config = project.driver_config.as_ref().map(ConnectionSummary::from);

        RecentProject {
            id: project.id,
            name: project.name,
            description: project.description,
            path: project.path,
            status: project.status,
            created_at: project.created_at,
            updated_at: project.updated_at,
            driver_config,
            can_manage: true,
        }
    }
}

impl From<&DriverConfig> for ConnectionSummary {
    fn from(config: &DriverConfig) -> Self {
        ConnectionSummary {
            id: config.id,
            driver_id: config.driver_id,
            driver: DriverSummary {
                id: config.driver_id,
                name: config.driver_id.name(),
                icon: config.driver_id.icon(),
            },
            read_only: config.read_only,
            connection_string: config.connection_string(),
            connection_location: config.connection_location(),
        }
    }
}
