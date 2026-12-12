use laravel::event::{Event, listener};
use laravel::model::Created;

use crate::models::{Project, User};
use crate::privileges;

/// The user who creates a project holds every privilege on it, with the grant option, to share it.
#[listener(at_dispatch)]
pub async fn grant_project_ownership(event: Event<Created<Project>>) -> laravel::Result<()> {
    if let Some(owner) = User::find(event.model.user_id).await? {
        privileges::grant_ownership(&event.model, &owner).await?;
    }

    Ok(())
}
