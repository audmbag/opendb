//! The privileges a group of routes needs, checked before its handlers.

use laravel::auth::Authenticated;
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use serde_json::json;

use crate::models::{Conversation, Project, ProjectPolicy, ProjectStatus, ProviderPolicy, User};

/// A draft has no pages until the last step of its creation: its routes answer as if it did not exist.
#[middleware]
pub async fn active_project(project: Project, request: Request, next: Next) -> laravel::Result<Response> {
    if project.status == ProjectStatus::Draft {
        return Err(laravel::abort(404));
    }

    Ok(next.run(request).await)
}

/// The pages of a project open to who holds a privilege on it or on one of its tables.
#[middleware]
pub async fn can_view_project(
    project: Project,
    Authenticated(user): Authenticated<User>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    user.authorize(ProjectPolicy::view, &project).await?;

    Ok(next.run(request).await)
}

/// The routes that change the database of a project, refused while the project is read-only: only reads run then.
#[middleware]
pub async fn writable_project(project: Project, request: Request, next: Next) -> laravel::Result<Response> {
    if project.is_read_only().await? {
        return Err(laravel::abort_with(
            403,
            json!({ "key": "projects.errors.read_only" }).to_string(),
        ));
    }

    Ok(next.run(request).await)
}

/// The settings, the connection and the deletion of a project, for who holds MANAGE PROJECT on it.
#[middleware]
pub async fn can_manage_project(
    project: Project,
    Authenticated(user): Authenticated<User>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    user.authorize(ProjectPolicy::update, &project).await?;

    Ok(next.run(request).await)
}

/// A conversation is reached by its user while they still hold a privilege on its project.
#[middleware]
pub async fn can_view_conversation_project(
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let project = Project::find_or_fail(conversation.project_id).await?;

    user.authorize(ProjectPolicy::view, &project).await?;

    Ok(next.run(request).await)
}

/// Copying the database of a project, for who holds CLONE on it.
#[middleware]
pub async fn can_clone_project(
    project: Project,
    Authenticated(user): Authenticated<User>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    user.authorize(ProjectPolicy::clone_database, &project).await?;

    Ok(next.run(request).await)
}

/// The AI providers and their keys, shared by every user, are changed by who holds MANAGE PROVIDERS, who alone sees
/// their usage too.
#[middleware]
pub async fn can_manage_providers(
    Authenticated(user): Authenticated<User>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    user.authorize(ProviderPolicy::manage, ()).await?;

    Ok(next.run(request).await)
}
