//! The roles of opendb, named sets of privileges given to users like the roles of MySQL 8, managed with the CREATE
//! USER privilege.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::db::{self, col};
use laravel::http::{Created, Json};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{AccessRole, RolePolicy, User};

/// A role created, like CREATE ROLE in MySQL.
#[laravel::input]
#[validate(authenticated)]
pub struct NewRole {
    #[validate(
        required.message("validation.required"),
        max_length(60).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
        unique(AccessRole::name).message("validation.unique"),
    )]
    pub name: String,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub description: Option<String>,
}

/// A role renamed or described again.
#[laravel::input]
#[validate(authenticated)]
pub struct ChangedRole {
    #[validate(
        required.message("validation.required"),
        max_length(60).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
        unique(AccessRole::name, ignore = route("access_role")).message("validation.unique"),
    )]
    pub name: String,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub description: Option<String>,
}

/// A role as the list of the roles shows it, with the number of its users.
#[derive(Serialize)]
struct RoleSummary {
    id: u64,
    name: String,
    description: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    users_count: u64,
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

pub async fn index(Authenticated(actor): Authenticated<User>) -> laravel::Result<Json<Value>> {
    actor.authorize(RolePolicy::manage, ()).await?;

    let holders: Vec<u64> = db::table("role_user").pluck::<u64>("role_id").await?;
    let mut counts: HashMap<u64, u64> = HashMap::new();

    for role in holders {
        *counts.entry(role).or_default() += 1;
    }

    let roles: Vec<RoleSummary> = AccessRole::query()
        .order_by(AccessRole::name)
        .get()
        .await?
        .into_iter()
        .map(|role| {
            let count = counts.get(&role.id).copied().unwrap_or_default();

            RoleSummary::of(role, count)
        })
        .collect();

    Ok(Json(json!({ "data": roles })))
}

pub async fn store(
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<NewRole>,
) -> laravel::Result<Created<Value>> {
    actor.authorize(RolePolicy::manage, ()).await?;

    let NewRole { name, description } = input;
    let role = create!(AccessRole {
        name: name.clone(),
        description: description.filter(|text| !text.is_empty()),
    })
    .await?;

    Ok(Created(json!({
        "data": RoleSummary::of(role, 0),
        "message": { "key": "users.messages.role_created", "params": { "name": name } },
    })))
}

pub async fn update(
    mut access_role: AccessRole,
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<ChangedRole>,
) -> laravel::Result<Json<Value>> {
    actor.authorize(RolePolicy::manage, ()).await?;

    let ChangedRole { name, description } = input;

    update!(access_role {
        name: name.clone(),
        description: description.filter(|text| !text.is_empty()),
    })
    .await?;

    let users_count = db::table("role_user")
        .filter(col("role_id").eq(access_role.id))
        .count()
        .await?;

    Ok(Json(json!({
        "data": RoleSummary::of(access_role, users_count),
        "message": { "key": "users.messages.role_updated", "params": { "name": name } },
    })))
}

/// Delete the role: its users lose its privileges along with it.
pub async fn destroy(
    access_role: AccessRole,
    Authenticated(actor): Authenticated<User>,
) -> laravel::Result<Json<Value>> {
    actor.authorize(RolePolicy::manage, ()).await?;

    let name = access_role.name.clone();

    db::transaction(async |_| access_role.remove().await).await?;

    Ok(Json(json!({
        "message": { "key": "users.messages.role_deleted", "params": { "name": name } },
    })))
}
