use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::str::Ulid;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::models::{ConnectionLocation, Driver, DriverConfig, Project, ProjectStatus, User};
use crate::privileges::{Privilege, PrivilegeSet};

const RECENT_PROJECTS: u64 = 4;

#[laravel::auth::page(home)]
pub async fn show(user: Authenticated<User>) -> laravel::Result<Page> {
    let privileges = PrivilegeSet::of(&user).await?;

    let project_count = Project::query()
        .filter(Project::is_not_draft())
        .scope(|query| Project::accessible_by(query, &privileges))
        .count()
        .await?;

    let recent_projects = if project_count > 0 {
        inertia::defer(async move || recent_projects(&privileges).await)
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

async fn recent_projects(privileges: &PrivilegeSet) -> laravel::Result<Vec<RecentProject>> {
    let projects = Project::query()
        .filter(Project::is_not_draft())
        .scope(|query| Project::accessible_by(query, privileges))
        .with(Project::driver_config)
        .order_by(Project::created_at.desc())
        .limit(RECENT_PROJECTS)
        .get()
        .await?;

    Ok(projects
        .into_iter()
        .map(|project| {
            let can_manage = privileges.allows(Privilege::ManageProject, Some(&project.key()), None);

            RecentProject::of(project, can_manage)
        })
        .collect())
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
    /// Whether the user may delete the project.
    can_manage: bool,
}

/// A connection as the list of the projects shows it, without its secrets.
#[derive(Serialize)]
pub struct ConnectionSummary {
    id: u64,
    driver_id: Driver,
    driver: DriverSummary,
    read_only: bool,
    /// The address of the database, its password masked, only for who manages the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_string: Option<String>,
    connection_location: ConnectionLocation,
}

#[derive(Serialize)]
struct DriverSummary {
    id: Driver,
    name: &'static str,
    icon: String,
}

impl RecentProject {
    fn of(project: Project, can_manage: bool) -> Self {
        let driver_config = project.driver_config.as_ref().map(|config| {
            let summary = ConnectionSummary::from(config);

            if can_manage { summary } else { summary.without_address() }
        });

        RecentProject {
            id: project.id,
            name: project.name,
            description: project.description,
            path: project.path,
            status: project.status,
            created_at: project.created_at,
            updated_at: project.updated_at,
            driver_config,
            can_manage,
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
            connection_string: Some(config.connection_string()),
            connection_location: config.connection_location(),
        }
    }
}

impl ConnectionSummary {
    /// The connection without its address: who does not manage the project only needs its system and where it is.
    pub fn without_address(self) -> Self {
        Self {
            connection_string: None,
            ..self
        }
    }
}
