//! The users of opendb, managed with the CREATE USER privilege, like the accounts of MySQL: their name, their password
//! and their roles. Their own privileges are granted through the grants.

use laravel::auth::Authenticated;
use laravel::hash::Password;
use laravel::http::{Created, Json};
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, Validate, ValidatesRequest, invalid};
use serde_json::{Value, json};

use crate::accounts;
use crate::models::{AccessRole, User, UserPolicy};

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

/// An account renamed, with a new password when one is typed, and its roles when they are sent. Its name must be
/// unique among the other accounts, which [`ChangedAccount::rules_for`] adds.
#[laravel::input]
pub struct ChangedAccount {
    #[validate(
        required.message("validation.required"),
        max_length(50).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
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

impl ChangedAccount {
    /// The rules of the account's form: those of its fields, and a name no other account has. The console checks its
    /// answers with them too.
    pub fn rules_for(account: &User) -> Rules {
        Self::declared_rules().field(
            "name",
            [Rule::from(
                Rule::unique(User::name).ignore(account.id).message("validation.unique"),
            )],
        )
    }
}

impl ValidatesRequest for ChangedAccount {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, _rules: Rules) -> laravel::Result<Rules> {
        Ok(Self::rules_for(&request.model::<User>("user").await?))
    }
}

pub async fn index(Authenticated(actor): Authenticated<User>) -> laravel::Result<Json<Value>> {
    actor.authorize(UserPolicy::view_any, ()).await?;

    Ok(Json(json!({ "data": accounts::users().await? })))
}

pub async fn store(
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<NewAccount>,
) -> laravel::Result<Created<Value>> {
    actor.authorize(UserPolicy::create, ()).await?;

    let NewAccount { name, password, roles } = input;
    let user = accounts::create_user(&name, password, &roles.unwrap_or_default()).await?;

    Ok(Created(json!({
        "data": accounts::account(user).await?,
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

    accounts::update_user(&mut user, &name, password, roles.as_deref()).await?;

    Ok(Json(json!({
        "data": accounts::account(user).await?,
        "message": { "key": "users.messages.updated", "params": { "name": name } },
    })))
}

/// Delete the account and what it holds, but never the root.
pub async fn destroy(user: User, Authenticated(actor): Authenticated<User>) -> laravel::Result<Json<Value>> {
    actor.authorize(UserPolicy::delete, &user).await?;

    if user.is_root {
        invalid!(user => "users.errors.root_deleted");
    }

    let name = user.name.clone();

    accounts::delete_user(user).await?;

    Ok(Json(json!({
        "message": { "key": "users.messages.deleted", "params": { "name": name } },
    })))
}
