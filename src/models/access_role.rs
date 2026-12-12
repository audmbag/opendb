use laravel::auth::{Access, policy};
use laravel::db::{self, col};
use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;

use crate::models::{Grant, ProjectPolicy, User};
use crate::privileges::{GranteeType, Privilege, PrivilegeSet};

/// A named set of privileges, like a role of MySQL 8: its users hold its privileges as long as they have it. Named
/// apart from the role of a message of a conversation.
#[model(table = "roles")]
pub struct AccessRole {
    pub id: u64,
    pub name: String,
    pub description: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl AccessRole {
    /// The ids of the users holding the role.
    pub async fn user_ids(&self) -> laravel::Result<Vec<u64>> {
        db::table("role_user")
            .filter(col("role_id").eq(self.id))
            .pluck::<u64>("user_id")
            .await
    }

    /// Delete the role: its users lose its privileges along with it.
    pub async fn remove(self) -> laravel::Result<()> {
        Grant::query()
            .filter(Grant::grantee_type.eq(GranteeType::Role) & Grant::grantee_id.eq(self.id))
            .delete()
            .await?;

        self.delete().await?;

        Ok(())
    }
}

/// The roles are managed with the CREATE USER privilege, like CREATE ROLE in MySQL.
pub struct RolePolicy;

#[policy]
impl RolePolicy {
    pub async fn manage(user: &User) -> laravel::Result<Access> {
        Ok(ProjectPolicy::allowed(PrivilegeSet::of(user).await?.allows(
            Privilege::CreateUser,
            None,
            None,
        )))
    }
}

#[factory(AccessRole)]
pub struct AccessRoleFactory;

impl AccessRoleFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<AccessRole> {
        create!(AccessRole {
            name: fake.unique().word(),
        })
    }
}
