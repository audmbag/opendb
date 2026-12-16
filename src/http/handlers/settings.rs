//! The settings of the signed-in user that the server keeps: their account, and what the application is.

use laravel::auth::{Auth, Authenticated};
use laravel::hash::Password;
use laravel::http::Json;
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, Validate, ValidatesRequest};
use serde::Serialize;
use serde_json::{Value, json};

use crate::ai::instructions::AccessMode;
use crate::ai::settings::{AgentSettings, SchemaApplyMode};
use crate::ai::target::Effort;
use crate::exports::settings::ExportSettings;
use crate::exports::{Compression, ExportFormat};
use crate::installation::Installation;
use crate::models::User;

/// The name the user signs in with and, when it changes, their password confirmed by the current one. The messages with
/// parameters are a JSON `{key, params}` that the page translates, with `:max` and `:min` filled in by the rule. The name
/// must be unique among the other accounts and the current password right, which [`Account::rules_for`] adds.
#[laravel::input]
pub struct Account {
    #[validate(
        required.message("validation.required"),
        max_length(50).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub name: String,
    #[validate(
        invalid = "validation.password_bytes",
        required_with(password)
            .message(r#"{"key":"validation.required_with","params":{"values":{"key":"attributes.new_password"}}}"#),
    )]
    pub current_password: Option<Password>,
    #[validate(
        invalid = "validation.password_bytes",
        password.message(r#"{"key":"validation.min.string","params":{"min":":min"}}"#),
        confirmed.message("validation.confirmed"),
    )]
    pub password: Option<Password>,
}

impl Account {
    /// The rules of the account's form: those of its fields, a name no other account has, and the current password
    /// checked by `current_password`, the rule of the request or the one of the console.
    pub fn rules_for(user: &User, current_password: Rule) -> Rules {
        Self::declared_rules()
            .field(
                "name",
                [Rule::from(
                    Rule::unique(User::name).ignore(user.id).message("validation.unique"),
                )],
            )
            .field(
                "current_password",
                [current_password.message("validation.current_password")],
            )
    }
}

impl ValidatesRequest for Account {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, _rules: Rules) -> laravel::Result<Rules> {
        let user: User = request.user().await?.ok_or_else(|| laravel::abort(401))?;

        Ok(Self::rules_for(&user, Rule::current_password()))
    }
}

/// How the agent behaves by default for the user. The limits are those of [`crate::ai::settings::STEPS`] and
/// [`crate::ai::settings::ROWS`].
#[laravel::input]
#[validate(authenticated)]
#[serde(rename_all = "camelCase")]
pub struct AgentInput {
    #[validate(required.message("validation.required"))]
    pub access_mode: AccessMode,
    #[validate(required.message("validation.required"))]
    pub effort: Effort,
    #[validate(
        required.message("validation.required"),
        between(3.0, 50.0).message(r#"{"key":"validation.between.numeric","params":{"min":3,"max":50}}"#),
    )]
    pub max_steps: usize,
    #[validate(
        required.message("validation.required"),
        between(10.0, 1000.0).message(r#"{"key":"validation.between.numeric","params":{"min":10,"max":1000}}"#),
    )]
    pub max_rows: usize,
    /// When the changes of the assistant of the diagram run; the default one for a page that does not send it.
    #[serde(default)]
    pub schema_apply_mode: SchemaApplyMode,
}

/// Save how the agent behaves by default, the other settings of the user kept as they are.
pub async fn update_agent(
    Authenticated(mut user): Authenticated<User>,
    Valid(input): Valid<AgentInput>,
) -> laravel::Result<Json<Value>> {
    save_agent(&mut user, input).await?;

    Ok(Json(json!({ "message": "settings.messages.agent_saved" })))
}

/// Keep how the agent behaves by default for the user, the other settings kept as they are.
pub async fn save_agent(user: &mut User, input: AgentInput) -> laravel::Result<()> {
    let agent = AgentSettings {
        access_mode: input.access_mode,
        effort: input.effort,
        max_steps: input.max_steps,
        max_rows: input.max_rows,
        schema_apply_mode: input.schema_apply_mode,
    };
    let settings = agent.saved_in(user.settings.as_ref());

    update!(user {
        settings: Some(settings)
    })
    .await
}

/// The format and the compression of the exports the agent writes when the user asks for neither.
#[laravel::input]
#[validate(authenticated)]
pub struct ExportInput {
    #[validate(required.message("validation.required"))]
    pub format: ExportFormat,
    #[validate(required.message("validation.required"))]
    pub compression: Compression,
}

/// Save the settings of the exports, the other settings of the user kept as they are.
pub async fn update_export(
    Authenticated(mut user): Authenticated<User>,
    Valid(input): Valid<ExportInput>,
) -> laravel::Result<Json<Value>> {
    save_export(&mut user, input).await?;

    Ok(Json(json!({ "message": "settings.messages.export_saved" })))
}

/// Keep the settings of the exports of the user, the other settings kept as they are.
pub async fn save_export(user: &mut User, input: ExportInput) -> laravel::Result<()> {
    let export = ExportSettings {
        format: input.format,
        compression: input.compression,
    };
    let settings = export.saved_in(user.settings.as_ref());

    update!(user {
        settings: Some(settings)
    })
    .await
}

/// What the user may need to know about the running application, such as where it keeps its data.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationInfo {
    pub name: String,
    pub version: &'static str,
    pub environment: String,
    pub rust_version: &'static str,
    pub laravel_version: &'static str,
    pub operating_system: String,
    pub data_directory: String,
    pub log_directory: String,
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
    Json(json!({ "data": application_info() }))
}

/// What the about page and the console show of the running application.
pub fn application_info() -> ApplicationInfo {
    let app = &laravel::config().app;
    let absolute = |path: std::path::PathBuf| std::path::absolute(&path).unwrap_or(path).display().to_string();

    ApplicationInfo {
        name: app.name.clone(),
        version: env!("CARGO_PKG_VERSION"),
        environment: app.env.to_string(),
        rust_version: env!("RUSTC_VERSION"),
        laravel_version: laravel::VERSION,
        operating_system: operating_system(),
        data_directory: Installation::current().map_or_else(
            || absolute(app.storage_path("app")),
            |installation| absolute(installation.home.clone()),
        ),
        log_directory: Installation::current().map_or_else(
            || absolute(app.storage_path("logs")),
            |installation| absolute(installation.logs()),
        ),
    }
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
