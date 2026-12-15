//! The roles of opendb managed from the terminal, like the roles of MySQL 8, with the CREATE USER privilege; the answers
//! are checked by the input of the page of the roles.

use laravel::console::{Console, command};
use laravel::prelude::*;
use laravel::validation::Validate;
use serde_json::json;

use crate::accounts;
use crate::console::account::{self, choose_account, choose_role};
use crate::console::form::{self, Attributes};
use crate::http::handlers::roles::{ChangedRole, NewRole};
use crate::lang::Locale;
use crate::models::{RolePolicy, User};

/// The names of the fields in the messages, as the page of the roles gives them.
const ATTRIBUTES: Attributes = &[
    ("name", "attributes.role_name"),
    ("description", "attributes.description"),
];

/// List the roles of OpenDB with their number of users.
#[command("role:list")]
pub async fn list(
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(_actor) = administrator(console, name, locale).await? else {
        return Ok(1);
    };

    console.table(
        ["role", "description", "users"].map(|field| locale.message(&format!("users.fields.{field}"), &[])),
        accounts::roles().await?.into_iter().map(|role| {
            [
                role.name,
                role.description.unwrap_or_default(),
                role.users_count.to_string(),
            ]
        }),
    );

    Ok(0)
}

/// Create a role, like CREATE ROLE in MySQL; grant it privileges with privilege:grant --role.
#[command("role:create")]
pub async fn create(
    /// The name of the new role; asked when it is not given.
    role: Option<String>,
    /// What the role is for.
    #[arg(long)]
    description: Option<String>,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(_actor) = administrator(console, name, locale).await? else {
        return Ok(1);
    };
    let asks = role.is_none();
    let role = match role {
        Some(role) => role,
        None => {
            console
                .ask(locale.message("users.fields.role", &[]))
                .required(true)
                .await?
        }
    };
    let description = match description {
        Some(description) => Some(description),
        None if asks => Some(
            console
                .ask(locale.message("users.fields.description", &[]))
                .default("")
                .await?,
        ),
        None => None,
    };
    let answers = json!({ "name": role, "description": description });
    let Some(NewRole { name, description }) =
        form::validated::<NewRole>(console, locale, NewRole::declared_rules(), answers, ATTRIBUTES).await?
    else {
        return Ok(1);
    };

    accounts::create_role(&name, description).await?;
    console.success(locale.message("users.messages.role_created", &[("name", &name)]));

    Ok(0)
}

/// Rename a role or change its description; without an option, every answer is asked.
#[command("role:update")]
pub async fn update(
    /// The name of the role; asked when it is not given.
    role: Option<String>,
    /// The new name of the role.
    #[arg(long)]
    rename: Option<String>,
    /// What the role is for.
    #[arg(long)]
    description: Option<String>,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(_actor) = administrator(console, name, locale).await? else {
        return Ok(1);
    };
    let Some(role) = choose_role(console, role, locale).await? else {
        return Ok(1);
    };
    let asks = rename.is_none() && description.is_none();
    let new_name = match rename {
        Some(rename) => rename,
        None if asks => {
            console
                .ask(locale.message("users.fields.role", &[]))
                .default(role.name.clone())
                .required(true)
                .await?
        }
        None => role.name.clone(),
    };
    let description = match description {
        Some(description) => Some(description),
        None if asks => Some(
            console
                .ask(locale.message("users.fields.description", &[]))
                .default(role.description.clone().unwrap_or_default())
                .await?,
        ),
        None => role.description.clone(),
    };
    let answers = json!({ "name": new_name, "description": description });
    let Some(ChangedRole { name, description }) =
        form::validated::<ChangedRole>(console, locale, ChangedRole::rules_for(&role), answers, ATTRIBUTES).await?
    else {
        return Ok(1);
    };

    accounts::update_role(role, &name, description).await?;
    console.success(locale.message("users.messages.role_updated", &[("name", &name)]));

    Ok(0)
}

/// Delete a role, like DROP ROLE in MySQL: its users lose its privileges.
#[command("role:delete")]
pub async fn delete(
    /// The name of the role; asked when it is not given.
    role: Option<String>,
    /// Delete without asking to confirm.
    #[arg(long)]
    force: bool,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(_actor) = administrator(console, name, locale).await? else {
        return Ok(1);
    };
    let Some(role) = choose_role(console, role, locale).await? else {
        return Ok(1);
    };
    let holders = role.user_ids().await?.len() as u64;

    if !force
        && !console
            .confirm(locale.choice("users.questions.delete_role", holders, &[("name", &role.name)]))
            .default(false)
            .await?
    {
        return Ok(0);
    }

    let name = role.name.clone();

    laravel::db::transaction(async |_| role.remove().await).await?;
    console.success(locale.message("users.messages.role_deleted", &[("name", &name)]));

    Ok(0)
}

/// Give a role to a user, like GRANT role TO user in MySQL, or take it back with --revoke.
#[command("role:assign")]
pub async fn assign(
    /// The name of the role; asked when it is not given.
    role: Option<String>,
    /// The name of the user; asked when it is not given.
    user: Option<String>,
    /// Take the role back from the user instead.
    #[arg(long)]
    revoke: bool,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(_actor) = administrator(console, name, locale).await? else {
        return Ok(1);
    };
    let Some(role) = choose_role(console, role, locale).await? else {
        return Ok(1);
    };
    let Some(account) = choose_account(console, user, locale).await? else {
        return Ok(1);
    };

    if account.is_root {
        console.error(locale.message("privileges.errors.root", &[]));

        return Ok(1);
    }

    let message = if revoke {
        accounts::unassign_role(&role, &account).await?;

        "users.messages.role_unassigned"
    } else {
        accounts::assign_role(&role, &account).await?;

        "users.messages.role_assigned"
    };

    console.success(locale.message(message, &[("role", &role.name), ("name", &account.name)]));

    Ok(0)
}

/// The account logged in, when it manages the roles; None once the refusal is reported.
async fn administrator(console: &mut Console, name: Option<String>, locale: Locale) -> laravel::Result<Option<User>> {
    let Some(actor) = account::authenticate(console, name, locale).await? else {
        return Ok(None);
    };

    if !actor.can(RolePolicy::manage, ()).await? {
        console.error(locale.message("users.errors.denied", &[]));

        return Ok(None);
    }

    Ok(Some(actor))
}
