//! The users of opendb managed from the terminal, like the accounts of MySQL: an administrator logs in, and the answers
//! are checked by the input of the page of the users, so that the console allows exactly what the page allows.

use laravel::console::{Console, command, escape_markup};
use laravel::prelude::*;
use laravel::validation::Validate;
use serde_json::json;

use crate::accounts;
use crate::console::account::{self, choose_account, role_ids, role_names};
use crate::console::form::{self, Attributes};
use crate::http::handlers::users::{ChangedAccount, NewAccount};
use crate::lang::Locale;
use crate::models::UserPolicy;

/// The names of the fields in the messages, as the page of the users gives them.
const ATTRIBUTES: Attributes = &[
    ("name", "attributes.username"),
    ("password", "attributes.password"),
    ("roles", "attributes.roles"),
];

/// List the users of OpenDB with their roles.
#[command("user:list")]
pub async fn list(
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(actor) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };

    if !actor.can(UserPolicy::view_any, ()).await? {
        console.error(locale.message("users.errors.denied", &[]));

        return Ok(1);
    }

    console.table(
        [
            locale.message("users.fields.name", &[]),
            locale.message("users.fields.roles", &[]),
        ],
        accounts::users().await?.into_iter().map(|account| {
            let roles: Vec<String> = account.roles.into_iter().map(|role| role.name).collect();
            let name = if account.is_root {
                format!("{} (root)", account.name)
            } else {
                account.name
            };

            [name, roles.join(", ")]
        }),
    );

    Ok(0)
}

/// Create a user, like CREATE USER in MySQL; their password is always asked.
#[command("user:create")]
pub async fn create(
    /// The name of the new user; asked when it is not given.
    user: Option<String>,
    /// A role of the new user, by its name; asked when none is given.
    #[arg(long)]
    role: Vec<String>,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(actor) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };

    if !actor.can(UserPolicy::create, ()).await? {
        console.error(locale.message("users.errors.denied", &[]));

        return Ok(1);
    }

    let user = match user {
        Some(user) => user,
        None => {
            console
                .ask(locale.message("users.fields.name", &[]))
                .required(true)
                .await?
        }
    };
    let (password, confirmation) = ask_password(console, locale).await?;
    let role_names = if role.is_empty() {
        ask_roles(console, locale, Vec::new()).await?
    } else {
        role
    };
    let Some(roles) = role_ids(console, &role_names, locale).await? else {
        return Ok(1);
    };
    let answers = json!({
        "name": user,
        "password": password,
        "password_confirmation": confirmation,
        "roles": roles,
    });
    let Some(input) =
        form::validated::<NewAccount>(console, locale, NewAccount::declared_rules(), answers, ATTRIBUTES).await?
    else {
        return Ok(1);
    };
    let NewAccount { name, password, roles } = input;

    accounts::create_user(&name, password, &roles.unwrap_or_default()).await?;
    console.success(locale.message("users.messages.created", &[("name", &name)]));

    Ok(0)
}

/// Rename a user, change their password or their roles; without an option, every answer is asked.
#[command("user:update")]
pub async fn update(
    /// The name of the user; asked when it is not given.
    user: Option<String>,
    /// The new name of the user.
    #[arg(long)]
    rename: Option<String>,
    /// Ask for a new password.
    #[arg(long)]
    password: bool,
    /// The roles of the user, by their names, which replace their roles.
    #[arg(long)]
    role: Vec<String>,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(actor) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };
    let Some(mut account) = choose_account(console, user, locale).await? else {
        return Ok(1);
    };

    if !actor.can(UserPolicy::update, &account).await? {
        console.error(locale.message("users.errors.denied", &[]));

        return Ok(1);
    }

    let asks = rename.is_none() && !password && role.is_empty();
    let new_name = match rename {
        Some(rename) => rename,
        None if asks => {
            console
                .ask(locale.message("users.fields.name", &[]))
                .default(account.name.clone())
                .required(true)
                .await?
        }
        None => account.name.clone(),
    };
    let mut answers = json!({ "name": new_name });

    if password
        || (asks
            && console
                .confirm(locale.message("users.questions.change_password", &[]))
                .default(false)
                .await?)
    {
        let (password, confirmation) = ask_password(console, locale).await?;

        answers["password"] = json!(password);
        answers["password_confirmation"] = json!(confirmation);
    }

    let role_names = match (role.is_empty(), asks && !account.is_root) {
        (false, _) => Some(role),
        (true, true) => {
            let held = accounts::account(account.clone())
                .await?
                .roles
                .into_iter()
                .map(|role| role.name)
                .collect();

            Some(ask_roles(console, locale, held).await?)
        }
        (true, false) => None,
    };

    if let Some(role_names) = &role_names {
        let Some(roles) = role_ids(console, role_names, locale).await? else {
            return Ok(1);
        };

        answers["roles"] = json!(roles);
    }

    let Some(input) = form::validated::<ChangedAccount>(
        console,
        locale,
        ChangedAccount::rules_for(&account),
        answers,
        ATTRIBUTES,
    )
    .await?
    else {
        return Ok(1);
    };
    let ChangedAccount { name, password, roles } = input;
    let roles = role_names.map(|_| roles.unwrap_or_default());

    accounts::update_user(&mut account, &name, password, roles.as_deref()).await?;
    console.success(locale.message("users.messages.updated", &[("name", &name)]));

    Ok(0)
}

/// Delete a user with their privileges, like DROP USER in MySQL; the root is never deleted.
#[command("user:delete")]
pub async fn delete(
    /// The name of the user; asked when it is not given.
    user: Option<String>,
    /// Delete without asking to confirm.
    #[arg(long)]
    force: bool,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(actor) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };
    let Some(account) = choose_account(console, user, locale).await? else {
        return Ok(1);
    };

    if account.is_root || !actor.can(UserPolicy::delete, &account).await? {
        let refusal = if account.is_root {
            "users.errors.root_deleted"
        } else {
            "users.errors.denied"
        };

        console.error(locale.message(refusal, &[]));

        return Ok(1);
    }

    if !force
        && !console
            .confirm(locale.message("users.questions.delete", &[("name", &account.name)]))
            .default(false)
            .await?
    {
        return Ok(0);
    }

    let name = account.name.clone();

    accounts::delete_user(account).await?;
    console.success(locale.message("users.messages.deleted", &[("name", &name)]));

    Ok(0)
}

/// The password and its confirmation, asked through hidden prompts.
async fn ask_password(console: &mut Console, locale: Locale) -> laravel::Result<(String, String)> {
    let password = console
        .password(locale.message("users.fields.password", &[]))
        .required(true)
        .await?;
    let confirmation = console
        .password(locale.message("users.fields.password_confirmation", &[]))
        .required(true)
        .await?;

    Ok((password, confirmation))
}

/// The roles checked among every role, those given checked first; none when there is no role.
async fn ask_roles(console: &mut Console, locale: Locale, held: Vec<String>) -> laravel::Result<Vec<String>> {
    let names = role_names().await?;

    if names.is_empty() {
        return Ok(Vec::new());
    }

    console.markup(format!(
        "<fg=gray>{}</>",
        escape_markup(locale.message("users.hints.roles", &[]))
    ));

    Ok(console
        .multiselect(locale.message("users.fields.roles", &[]), names)
        .default(held)
        .await?)
}
