use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::inertia::{self, Inertia, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::http::handlers::home;
use crate::models::User;

#[laravel::input]
#[validate(anyone)]
pub struct Login {
    #[validate(required.message("validation.required"))]
    name: String,
    #[validate(invalid = "validation.password_bytes", required.message("validation.required"))]
    password: Password,
}

#[laravel::auth::page(login)]
pub async fn create() -> Page {
    inertia::render("auth/login", props! {})
}

pub async fn store(auth: Auth<User>, session: Session, Valid(form): Valid<Login>) -> laravel::Result<Redirect> {
    let Some(user) = auth.validate(&form.name, &form.password).await? else {
        invalid!(failed => "auth.failed");
    };

    auth.login(&user).remember(true).await?;
    User::forget_default_password(&session);

    if user.uses_default_password(&session).await {
        inertia::flash("default_password", true)?;
    }

    Ok(Redirect::intended(home::show, ()))
}

pub async fn destroy(auth: Auth<User>, inertia: Inertia) -> laravel::Result<Redirect> {
    auth.logout().await?;

    inertia.clear_history();

    Ok(redirect!(create))
}
