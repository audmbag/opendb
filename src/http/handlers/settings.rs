//! The settings of the signed-in user that the server keeps: their account, and what the application is.

use laravel::auth::{Auth, Authenticated};
use laravel::hash::Password;
use laravel::http::Json;
use laravel::model::update;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::User;

/// The name the user signs in with and, when it changes, their password confirmed by the current one. The messages with
/// parameters are a JSON `{key, params}` that the page translates, with `:max` and `:min` filled in by the rule.
#[laravel::input]
#[validate(authenticated)]
pub struct Account {
    #[validate(
        required.message("validation.required"),
        max_length(50).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
        unique(User::name, ignore = user).message("validation.unique"),
    )]
    pub name: String,
    #[validate(
        required_with(password)
            .message(r#"{"key":"validation.required_with","params":{"values":{"key":"attributes.new_password"}}}"#),
        current_password.message("validation.current_password"),
    )]
    pub current_password: Option<Password>,
    #[validate(
        password.message(r#"{"key":"validation.min.string","params":{"min":":min"}}"#),
        confirmed.message("validation.confirmed"),
    )]
    pub password: Option<Password>,
}

/// What the user may need to know about the running application, such as where it keeps its data.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ApplicationInfo {
    name: String,
    version: &'static str,
    environment: String,
    rust_version: &'static str,
    laravel_version: &'static str,
    operating_system: String,
    data_directory: String,
    log_directory: String,
}

/// Renames the user, and changes their password when they typed a new one. Changing it signs the user out of their
/// other sessions, and whether it is still the default one is checked again.
pub async fn update_account(
    auth: Auth<User>,
    Authenticated(mut user): Authenticated<User>,
    session: Session,
    Valid(account): Valid<Account>,
) -> laravel::Result<Json<Value>> {
    if account.name != user.name {
        update!(user { name: account.name }).await?;
    }

    if let Some(password) = &account.password {
        auth.update_password(password).await?;
        User::forget_default_password(&session);
    }

    Ok(Json(json!({ "message": "settings.messages.account_saved" })))
}

/// The version of the application, of what it is built with, and the folders it writes to.
pub async fn about() -> Json<Value> {
    let app = &laravel::config().app;
    let absolute = |path: std::path::PathBuf| std::path::absolute(&path).unwrap_or(path).display().to_string();

    Json(json!({
        "data": ApplicationInfo {
            name: app.name.clone(),
            version: env!("CARGO_PKG_VERSION"),
            environment: app.env.to_string(),
            rust_version: env!("RUSTC_VERSION"),
            laravel_version: laravel::VERSION,
            operating_system: operating_system(),
            data_directory: absolute(app.storage_path("app")),
            log_directory: absolute(app.storage_path("logs")),
        },
    }))
}

/// The system the application runs on, as its users name it, with the architecture of the processor.
fn operating_system() -> String {
    let name = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        other => other,
    };

    format!("{name} ({})", std::env::consts::ARCH)
}
