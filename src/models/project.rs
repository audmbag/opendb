use laravel::auth::{Access, policy};
use laravel::db::{Builder, Condition};
use laravel::model::{BelongsTo, Faker, HasOne, IntoCreate, create, factory, model};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::{DriverConfig, User};
use crate::privileges::{Privilege, PrivilegeSet};

/// A project stays a draft until its database connection is saved: drafts are left out of every list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    #[default]
    Draft,
    Active,
}

#[model]
pub struct Project {
    pub id: Ulid,
    pub name: String,
    pub description: Option<String>,
    pub path: String,
    #[default]
    pub status: ProjectStatus,
    pub user_id: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[has_one]
    pub driver_config: HasOne<Option<DriverConfig>>,
}

impl Project {
    pub fn is_not_draft() -> Condition {
        Project::status.ne(ProjectStatus::Draft)
    }

    /// The projects the user holds a privilege on, every one for the root or a privilege on the whole instance.
    pub fn accessible_by(query: Builder<Project>, privileges: &PrivilegeSet) -> Builder<Project> {
        match privileges.project_ids() {
            None => query,
            Some(ids) => {
                let ids: Vec<Ulid> = ids.iter().filter_map(|id| id.parse().ok()).collect();

                query.filter(Project::id.is_in(&ids))
            }
        }
    }

    /// Whether nothing may change the database of the project: neither the editor, nor the Tables page, nor the imports,
    /// nor the agent. Only reads run.
    pub async fn is_read_only(&self) -> laravel::Result<bool> {
        Ok(DriverConfig::query()
            .filter(DriverConfig::project_id.eq(self.id))
            .first()
            .await?
            .is_some_and(|config| config.read_only))
    }

    /// The key of the project in the privileges.
    pub fn key(&self) -> String {
        self.id.to_string()
    }
}

/// What a user may do with a project, after the privileges granted to them or to their roles; the root may do
/// everything.
pub struct ProjectPolicy;

#[policy]
impl ProjectPolicy {
    /// A user may open a project once they hold a privilege on it, on one of its tables, or on every project.
    pub async fn view(user: &User, project: &Project) -> laravel::Result<Access> {
        Ok(ProjectPolicy::allowed(
            PrivilegeSet::of(user).await?.has_any_on(&project.key()),
        ))
    }

    pub async fn create(user: &User) -> laravel::Result<Access> {
        ProjectPolicy::holds(user, Privilege::CreateProject, None).await
    }

    /// Change the settings, the connection or the memory of the project, or delete it.
    pub async fn update(user: &User, project: &Project) -> laravel::Result<Access> {
        ProjectPolicy::holds(user, Privilege::ManageProject, Some(project)).await
    }

    /// Let the agent change the database, which needs a privilege that changes it, on the project or one of its tables,
    /// and a project that is not read-only.
    pub async fn write_with_agent(user: &User, project: &Project) -> laravel::Result<Access> {
        Ok(ProjectPolicy::allowed(
            PrivilegeSet::of(user).await?.table_privileges(&project.key()).writes() && !project.is_read_only().await?,
        ))
    }

    pub async fn clone_database(user: &User, project: &Project) -> laravel::Result<Access> {
        ProjectPolicy::holds(user, Privilege::Clone, Some(project)).await
    }

    pub async fn send_mail(user: &User, project: &Project) -> laravel::Result<Access> {
        ProjectPolicy::holds(user, Privilege::SendMail, Some(project)).await
    }

    /// Grant or revoke privileges on the project or on its tables.
    pub async fn share(user: &User, project: &Project) -> laravel::Result<Access> {
        Ok(ProjectPolicy::allowed(
            PrivilegeSet::of(user).await?.can_grant_any(Some(&project.key()), None),
        ))
    }
}

impl ProjectPolicy {
    async fn holds(user: &User, privilege: Privilege, project: Option<&Project>) -> laravel::Result<Access> {
        let project = project.map(Project::key);

        Ok(ProjectPolicy::allowed(PrivilegeSet::of(user).await?.allows(
            privilege,
            project.as_deref(),
            None,
        )))
    }

    /// A refusal without words of its own is told in the language of the user.
    pub fn allowed(allowed: bool) -> Access {
        if allowed {
            Access::allow()
        } else {
            Access::deny(UNAUTHORIZED)
        }
    }
}

/// The refusal of the policies, as the key the page translates.
pub const UNAUTHORIZED: &str = "privileges.errors.unauthorized";

#[factory(Project)]
pub struct ProjectFactory;

impl ProjectFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Project> {
        create!(Project {
            user: User::factory(),
            name: fake.unique().word(),
            description: fake.sentence(),
            path: "/tmp",
            status: ProjectStatus::Active,
        })
    }

    pub fn draft(self) -> Self {
        self.state(|project, _| project.status(ProjectStatus::Draft))
    }
}
