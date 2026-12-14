//! Who runs a command, and on which project, asked like the login page and the project list do.

use laravel::console::{Choice, Console};
use laravel::hash;

use crate::lang::Locale;
use crate::models::{Project, User};
use crate::privileges::PrivilegeSet;

/// The user whose name and password are given: the password is only asked through a hidden prompt, so that it stays
/// out of the shell history and of the process list. None once the refusal is reported.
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
        Some(user) if hash::check(&password, &user.password).await => Ok(Some(user)),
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
