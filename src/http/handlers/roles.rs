//! The roles of opendb, named sets of privileges given to users like the roles of MySQL 8, managed with the CREATE
//! USER privilege.

use laravel::auth::Authenticated;
use laravel::http::{Created, Json};
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, Validate, ValidatesRequest};
use serde_json::{Value, json};

use crate::accounts;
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

/// A role renamed or described again. Its name must be unique among the other roles, which
/// [`ChangedRole::rules_for`] adds.
#[laravel::input]
pub struct ChangedRole {
    #[validate(
        required.message("validation.required"),
        max_length(60).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub name: String,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub description: Option<String>,
}

impl ChangedRole {
    /// The rules of the role's form: those of its fields, and a name no other role has. The console checks its answers
    /// with them too.
    pub fn rules_for(role: &AccessRole) -> Rules {
        Self::declared_rules().field(
            "name",
            [Rule::from(
                Rule::unique(AccessRole::name)
                    .ignore(role.id)
                    .message("validation.unique"),
            )],
        )
    }
}

impl ValidatesRequest for ChangedRole {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, _rules: Rules) -> laravel::Result<Rules> {
        Ok(Self::rules_for(&request.model::<AccessRole>("access_role").await?))
    }
}

pub async fn index(Authenticated(actor): Authenticated<User>) -> laravel::Result<Json<Value>> {
    actor.authorize(RolePolicy::manage, ()).await?;

    Ok(Json(json!({ "data": accounts::roles().await? })))
}

pub async fn store(
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<NewRole>,
) -> laravel::Result<Created<Value>> {
    actor.authorize(RolePolicy::manage, ()).await?;

    let NewRole { name, description } = input;
    let role = accounts::create_role(&name, description).await?;

    Ok(Created(json!({
        "data": role,
        "message": { "key": "users.messages.role_created", "params": { "name": name } },
    })))
}

pub async fn update(
    access_role: AccessRole,
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<ChangedRole>,
) -> laravel::Result<Json<Value>> {
    actor.authorize(RolePolicy::manage, ()).await?;

    let ChangedRole { name, description } = input;
    let role = accounts::update_role(access_role, &name, description).await?;

    Ok(Json(json!({
        "data": role,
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

    laravel::db::transaction(async |_| access_role.remove().await).await?;

    Ok(Json(json!({
        "message": { "key": "users.messages.role_deleted", "params": { "name": name } },
    })))
}
