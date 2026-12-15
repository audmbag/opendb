//! Who runs a command, and on which project, asked like the login page and the project list do.

use laravel::console::{Choice, Console};
use laravel::hash;

use crate::lang::Locale;
use crate::models::{AccessRole, Project, User};
use crate::privileges::PrivilegeSet;

/// The user whose name and password are given: the password is only asked through a hidden prompt, so that it stays
/// out of the shell history and of the process list. An account still using the password every installation starts
/// with is told how to change it. None once the refusal is reported.
pub async fn authenticate(
    console: &mut Console,
    name: Option<String>,
    locale: Locale,
) -> laravel::Result<Option<User>> {
    let name = match name {
        Some(name) => name,
        None => {
            console
                .ask(locale.message("login.username", &[]))
                .required(true)
                .await?
        }
    };
    let password = console
        .password(locale.message("login.password", &[]))
        .required(true)
        .await?;

    match User::query().filter(User::name.eq(name.trim())).first().await? {
        Some(user) if hash::check(&password, &user.password).await => {
            // Invited, not forced, to change the password every installation starts with.
            if user.has_default_password().await {
                let command = format!("opendb user:update '{}'", user.name.replace('\'', r"'\''"));

                console.warn(locale.message("console.default_password", &[("command", &command)]));
            }

            Ok(Some(user))
        }
        _ => {
            console.error(locale.message("console.invalid_credentials", &[]));

            Ok(None)
        }
    }
}

/// The project given by its id or its name, or else chosen among those the user may open. None once the reason is
/// reported: the user has no project, or none like the given one.
pub async fn choose_project(
    console: &mut Console,
    user: &User,
    given: Option<String>,
    locale: Locale,
) -> laravel::Result<Option<Project>> {
    let privileges = PrivilegeSet::of(user).await?;
    let projects = Project::query()
        .filter(Project::is_not_draft())
        .scope(|query| Project::accessible_by(query, &privileges))
        .order_by(Project::created_at.desc())
        .get()
        .await?;

    if let Some(given) = given {
        let project = projects
            .into_iter()
            .find(|project| project.key() == given || project.name == given);

        if project.is_none() {
            console.error(locale.message("console.project_not_found", &[("project", &given)]));
        }

        return Ok(project);
    }

    if projects.is_empty() {
        console.error(locale.message("console.no_project", &[]));

        return Ok(None);
    }

    let chosen = console
        .choice(
            locale.message("console.project", &[]),
            projects
                .iter()
                .map(|project| Choice::new(project.key(), project.name.clone()))
                .collect::<Vec<_>>(),
        )
        .searchable()
        .await?;

    Ok(projects.into_iter().find(|project| project.key() == chosen))
}

/// The account given by its name, or else chosen among every account. None once the reason is reported.
pub async fn choose_account(
    console: &mut Console,
    given: Option<String>,
    locale: Locale,
) -> laravel::Result<Option<User>> {
    let name = match given {
        Some(name) => name,
        None => {
            let names: Vec<String> = User::query()
                .order_by(User::name)
                .get()
                .await?
                .into_iter()
                .map(|user| user.name)
                .collect();

            console
                .choice(locale.message("users.fields.user", &[]), names)
                .searchable()
                .await?
        }
    };
    let account = User::query().filter(User::name.eq(name.as_str())).first().await?;

    if account.is_none() {
        console.error(locale.message("users.errors.unknown_user", &[("name", &name)]));
    }

    Ok(account)
}

/// The role given by its name, or else chosen among every role. None once the reason is reported.
pub async fn choose_role(
    console: &mut Console,
    given: Option<String>,
    locale: Locale,
) -> laravel::Result<Option<AccessRole>> {
    let name = match given {
        Some(name) => name,
        None => {
            let names = role_names().await?;

            if names.is_empty() {
                console.error(locale.message("users.errors.no_role", &[]));

                return Ok(None);
            }

            console
                .choice(locale.message("users.fields.role", &[]), names)
                .searchable()
                .await?
        }
    };
    let role = AccessRole::query()
        .filter(AccessRole::name.eq(name.as_str()))
        .first()
        .await?;

    if role.is_none() {
        console.error(locale.message("users.errors.unknown_role", &[("name", &name)]));
    }

    Ok(role)
}

/// The names of every role, in order.
pub async fn role_names() -> laravel::Result<Vec<String>> {
    Ok(AccessRole::query()
        .order_by(AccessRole::name)
        .get()
        .await?
        .into_iter()
        .map(|role| role.name)
        .collect())
}

/// The ids of the roles given by their names, or None once an unknown name is reported.
pub async fn role_ids(console: &mut Console, names: &[String], locale: Locale) -> laravel::Result<Option<Vec<u64>>> {
    let roles = AccessRole::query().filter(AccessRole::name.is_in(names)).get().await?;
    let mut ids = Vec::with_capacity(names.len());

    for name in names {
        match roles.iter().find(|role| &role.name == name) {
            Some(role) => ids.push(role.id),
            None => {
                console.error(locale.message("users.errors.unknown_role", &[("name", name)]));

                return Ok(None);
            }
        }
    }

    Ok(Some(ids))
}
