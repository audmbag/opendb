use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::ai::settings;
use crate::models::User;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;
        let default_password = match &user {
            Some(user) => user.uses_default_password(request.session()?).await,
            None => false,
        };

        // Until the privileges exist, every user may do everything, as the root does.
        let privileges = user
            .as_ref()
            .map(|_| json!({ "root": true, "global": [], "project": null }));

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
