use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use laravel::str::Ulid;
use serde_json::{Value, json};

use crate::ai::settings;
use crate::models::User;
use crate::privileges::PrivilegeSet;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;
        let default_password = match &user {
            Some(user) => user.uses_default_password(request.session()?).await,
            None => false,
        };

        let privileges = match &user {
            Some(user) => Some(shared_privileges(user, request).await?),
            None => None,
        };

        // The settings are given whole, every value missing from those saved filled with its default.
        let shared_user = user.as_ref().map(|user| {
            let mut shared = json!(user);

            shared["settings"] = settings::shared(user);

            shared
        });

        Ok(props! {
            name => laravel::config().app.name.clone(),
            auth => props! { user => shared_user, defaultPassword => default_password, privileges => privileges },
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}

/// What the user may do, for the pages to hide what the server would refuse anyway: on the whole instance, and on the
/// project of the page.
async fn shared_privileges(user: &User, request: &Request) -> laravel::Result<Value> {
    let privileges = PrivilegeSet::of(user).await?;
    let project = request
        .current_route()
        .and_then(|route| route.param("project"))
        .filter(|project| project.parse::<Ulid>().is_ok())
        .map(|project| {
            let mut shared = json!(privileges.table_privileges(project));

            shared["share"] = json!(privileges.can_grant_any(Some(project), None));

            shared
        });

    Ok(json!({
        "root": privileges.is_root(),
        "global": privileges.global_privileges(),
        "project": project,
    }))
}
