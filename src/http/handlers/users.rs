//! The users of opendb, managed with the CREATE USER privilege, like the accounts of MySQL: their name, their password
//! and their roles. Their own privileges are granted through the grants.

use std::collections::HashMap;
use std::path::Path;

use laravel::auth::Authenticated;
use laravel::db::{self, col, values};
use laravel::hash::Password;
use laravel::http::{Created, Json};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::validation::invalid;
use serde::Serialize;
use serde_json::{Value, json};

use crate::ai::tools::files::WORKSPACE_DIRECTORY;
use crate::models::{AccessRole, Grant, Project, User, UserPolicy};
use crate::privileges::GranteeType;

/// A new account: its name, its password, and its roles.
#[laravel::input]
#[validate(authenticated)]
pub struct NewAccount {
    #[validate(
        required.message("validation.required"),
        max_length(50).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
        unique(User::name).message("validation.unique"),
    )]
    pub name: String,
    #[validate(
        invalid = "validation.password_bytes",
        required.message("validation.required"),
        password.message(r#"{"key":"validation.min.string","params":{"min":":min"}}"#),
        confirmed.message("validation.confirmed"),
    )]
    pub password: Password,
    #[validate(bail, max_items(100), each(exists(AccessRole::id).message("validation.exists")))]
    pub roles: Option<Vec<u64>>,
}

/// An account renamed, with a new password when one is typed, and its roles when they are sent.
#[laravel::input]
#[validate(authenticated)]
pub struct ChangedAccount {
    #[validate(
        required.message("validation.required"),
        max_length(50).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
        unique(User::name, ignore = route("user")).message("validation.unique"),
    )]
    pub name: String,
    #[validate(
        invalid = "validation.password_bytes",
        password.message(r#"{"key":"validation.min.string","params":{"min":":min"}}"#),
        confirmed.message("validation.confirmed"),
    )]
    pub password: Option<Password>,
    #[validate(bail, max_items(100), each(exists(AccessRole::id).message("validation.exists")))]
    pub roles: Option<Vec<u64>>,
}

/// An account as the list of the users shows it.
#[derive(Serialize)]
pub struct Account {
    id: u64,
    name: String,
    is_root: bool,
    created_at: Timestamp,
    roles: Vec<RoleName>,
}

#[derive(Clone, Serialize)]
struct RoleName {
    id: u64,
    name: String,
}

pub async fn index(Authenticated(actor): Authenticated<User>) -> laravel::Result<Json<Value>> {
    actor.authorize(UserPolicy::view_any, ()).await?;

    let mut users = User::query().order_by(User::name).get().await?;

    users.sort_by_key(|user| !user.is_root);

    Ok(Json(json!({ "data": accounts(users).await? })))
}

pub async fn store(
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<NewAccount>,
) -> laravel::Result<Created<Value>> {
    actor.authorize(UserPolicy::create, ()).await?;

    let NewAccount { name, password, roles } = input;

    let user = db::transaction(async |_| {
        let user = create!(User {
            name: name.clone(),
            password,
            is_root: false,
        })
        .await?;

        sync_roles(&user, &roles.unwrap_or_default()).await?;

        Ok(user)
    })
    .await?;

    Ok(Created(json!({
        "data": account(user).await?,
        "message": { "key": "users.messages.created", "params": { "name": name } },
    })))
}

/// Rename the account, change its password when one is given, and its roles when they are given.
pub async fn update(
    mut user: User,
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<ChangedAccount>,
) -> laravel::Result<Json<Value>> {
    actor.authorize(UserPolicy::update, &user).await?;

    let ChangedAccount { name, password, roles } = input;

    db::transaction(async |_| {
        update!(user { name: name.clone() }).await?;

        if let Some(password) = password {
            update!(user { password }).await?;
        }

        if let Some(roles) = roles.filter(|_| !user.is_root) {
            sync_roles(&user, &roles).await?;
        }

        Ok(())
    })
    .await?;

    Ok(Json(json!({
        "data": account(user).await?,
        "message": { "key": "users.messages.updated", "params": { "name": name } },
    })))
}

/// Delete the account, like DROP USER in MySQL, which never drops a database: the projects it created go to the root,
/// so that the other users keep them, and the files it kept in the projects are deleted. Its privileges and its
/// conversations go with it, so that a new account never inherits them.
pub async fn destroy(user: User, Authenticated(actor): Authenticated<User>) -> laravel::Result<Json<Value>> {
    actor.authorize(UserPolicy::delete, &user).await?;

    if user.is_root {
        invalid!(user => "users.errors.root_deleted");
    }

    let name = user.name.clone();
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

    Ok(Json(json!({
        "message": { "key": "users.messages.deleted", "params": { "name": name } },
    })))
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

async fn account(user: User) -> laravel::Result<Account> {
    Ok(accounts(vec![user]).await?.remove(0))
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
