//! The users and the roles of opendb, as the settings pages and the console manage them: what the page of the users
//! and the commands `user:*` and `role:*` do once the input is valid and the privileges are checked.

use std::collections::HashMap;
use std::path::Path;

use laravel::db::{self, col, values};
use laravel::hash::Password;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use serde::Serialize;

use crate::ai::tools::files::WORKSPACE_DIRECTORY;
use crate::models::{AccessRole, Grant, Project, User};
use crate::privileges::GranteeType;

/// An account as the list of the users shows it.
#[derive(Serialize)]
pub struct Account {
    pub id: u64,
    pub name: String,
    pub is_root: bool,
    pub created_at: Timestamp,
    pub roles: Vec<RoleName>,
}

#[derive(Clone, Serialize)]
pub struct RoleName {
    pub id: u64,
    pub name: String,
}

/// A role as the list of the roles shows it, with the number of its users.
#[derive(Serialize)]
pub struct RoleSummary {
    pub id: u64,
    pub name: String,
    pub description: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub users_count: u64,
}

impl RoleSummary {
    fn of(role: AccessRole, users_count: u64) -> Self {
        RoleSummary {
            id: role.id,
            name: role.name,
            description: role.description,
            created_at: role.created_at,
            updated_at: role.updated_at,
            users_count,
        }
    }
}

/// Every account, the root first, then by name.
pub async fn users() -> laravel::Result<Vec<Account>> {
    let mut users = User::query().order_by(User::name).get().await?;

    users.sort_by_key(|user| !user.is_root);

    accounts(users).await
}

/// The account as the list of the users shows it.
pub async fn account(user: User) -> laravel::Result<Account> {
    Ok(accounts(vec![user]).await?.remove(0))
}

/// Create the account with its roles.
pub async fn create_user(name: &str, password: Password, roles: &[u64]) -> laravel::Result<User> {
    db::transaction(async |_| {
        let user = create!(User {
            name: name.to_owned(),
            password,
            is_root: false,
        })
        .await?;

        sync_roles(&user, roles).await?;

        Ok(user)
    })
    .await
}

/// Rename the account, change its password when one is given, and its roles when they are given: the root has no
/// role, holding every privilege.
pub async fn update_user(
    user: &mut User,
    name: &str,
    password: Option<Password>,
    roles: Option<&[u64]>,
) -> laravel::Result<()> {
    db::transaction(async |_| {
        update!(user { name: name.to_owned() }).await?;

        if let Some(password) = password {
            update!(user { password }).await?;
        }

        if let Some(roles) = roles.filter(|_| !user.is_root) {
            sync_roles(user, roles).await?;
        }

        Ok(())
    })
    .await
}

/// Delete the account, like DROP USER in MySQL, which never drops a database: the projects it created go to the root,
/// so that the other users keep them, and the files it kept in the projects are deleted. Its privileges and its
/// conversations go with it, so that a new account never inherits them.
pub async fn delete_user(user: User) -> laravel::Result<()> {
    let id = user.id;

    db::transaction(async |_| {
        if let Some(root) = User::query().filter(User::is_root.eq(true)).first().await? {
            update!(Project::query().filter(Project::user_id.eq(id)) { user_id: root.id }).await?;
        }

        Grant::query()
            .filter(Grant::grantee_type.eq(GranteeType::User) & Grant::grantee_id.eq(id))
            .delete()
            .await?;

        user.delete().await?;

        Ok(())
    })
    .await?;

    for project in Project::query().get().await? {
        let folder = Path::new(&project.path).join(format!("{WORKSPACE_DIRECTORY}/users/{id}"));

        let _ = tokio::fs::remove_dir_all(folder).await;
    }

    Ok(())
}

/// Every role by name, with the number of its users.
pub async fn roles() -> laravel::Result<Vec<RoleSummary>> {
    let holders: Vec<u64> = db::table("role_user").pluck::<u64>("role_id").await?;
    let mut counts: HashMap<u64, u64> = HashMap::new();

    for role in holders {
        *counts.entry(role).or_default() += 1;
    }

    Ok(AccessRole::query()
        .order_by(AccessRole::name)
        .get()
        .await?
        .into_iter()
        .map(|role| {
            let count = counts.get(&role.id).copied().unwrap_or_default();

            RoleSummary::of(role, count)
        })
        .collect())
}

/// Create the role, like CREATE ROLE in MySQL.
pub async fn create_role(name: &str, description: Option<String>) -> laravel::Result<RoleSummary> {
    let role = create!(AccessRole {
        name: name.to_owned(),
        description: description.filter(|text| !text.is_empty()),
    })
    .await?;

    Ok(RoleSummary::of(role, 0))
}

/// Rename the role, or describe it again.
pub async fn update_role(
    mut role: AccessRole,
    name: &str,
    description: Option<String>,
) -> laravel::Result<RoleSummary> {
    update!(role {
        name: name.to_owned(),
        description: description.filter(|text| !text.is_empty()),
    })
    .await?;

    let users_count = db::table("role_user")
        .filter(col("role_id").eq(role.id))
        .count()
        .await?;

    Ok(RoleSummary::of(role, users_count))
}

/// Give the role to the user, who holds its privileges from then on, like GRANT role TO user in MySQL.
pub async fn assign_role(role: &AccessRole, user: &User) -> laravel::Result<()> {
    if !role.user_ids().await?.contains(&user.id) {
        db::table("role_user")
            .insert(vec![values! { role_id: role.id, user_id: user.id }])
            .await?;
    }

    Ok(())
}

/// Take the role back from the user, like REVOKE role FROM user in MySQL.
pub async fn unassign_role(role: &AccessRole, user: &User) -> laravel::Result<()> {
    db::table("role_user")
        .filter(col("role_id").eq(role.id) & col("user_id").eq(user.id))
        .delete()
        .await?;

    Ok(())
}

/// Give the user exactly these roles.
async fn sync_roles(user: &User, roles: &[u64]) -> laravel::Result<()> {
    db::table("role_user")
        .filter(col("user_id").eq(user.id))
        .delete()
        .await?;

    let mut roles = roles.to_vec();

    roles.sort_unstable();
    roles.dedup();

    if !roles.is_empty() {
        let rows: Vec<_> = roles
            .iter()
            .map(|role| values! { role_id: *role, user_id: user.id })
            .collect();

        db::table("role_user").insert(rows).await?;
    }

    Ok(())
}

/// The accounts with their roles, read in two queries.
async fn accounts(users: Vec<User>) -> laravel::Result<Vec<Account>> {
    let ids: Vec<u64> = users.iter().map(|user| user.id).collect();
    let links: Vec<(u64, u64)> = db::table("role_user")
        .select([col("user_id"), col("role_id")])
        .filter(col("user_id").is_in(&ids))
        .get::<(u64, u64)>()
        .await?;
    let role_ids: Vec<u64> = links.iter().map(|(_, role)| *role).collect();
    let roles: HashMap<u64, RoleName> = AccessRole::query()
        .filter(AccessRole::id.is_in(&role_ids))
        .order_by(AccessRole::name)
        .get()
        .await?
        .into_iter()
        .map(|role| {
            (
                role.id,
                RoleName {
                    id: role.id,
                    name: role.name,
                },
            )
        })
        .collect();

    Ok(users
        .into_iter()
        .map(|user| {
            let mut held: Vec<RoleName> = links
                .iter()
                .filter(|(holder, _)| *holder == user.id)
                .filter_map(|(_, role)| roles.get(role).cloned())
                .collect();

            held.sort_by(|left, right| left.name.cmp(&right.name));

            Account {
                id: user.id,
                name: user.name,
                is_root: user.is_root,
                created_at: user.created_at,
                roles: held,
            }
        })
        .collect())
}
