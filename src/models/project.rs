use laravel::db::{Builder, Condition};
use laravel::model::{BelongsTo, Faker, HasOne, IntoCreate, create, factory, model};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::{DriverConfig, User};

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

    /// The projects the user may open. Every one for now, as for the root, until the privileges arrive.
    pub fn accessible_by(query: Builder<Project>, _user: &User) -> Builder<Project> {
        query
    }
}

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
