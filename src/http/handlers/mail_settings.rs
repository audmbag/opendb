//! The SMTP server each user sends the mails of the agent through.

use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::model::{create, update};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::mail::SmtpServer;
use crate::models::{MailEncryption, MailSetting, User};

/// The settings of an SMTP server as the user fills them. An empty password keeps the saved one.
#[laravel::input]
#[validate(authenticated)]
pub struct MailSettingInput {
    #[validate(
        required.message("validation.required"),
        max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub host: String,
    #[validate(
        required.message("validation.required"),
        between(1.0, 65535.0).message(r#"{"key":"validation.between.numeric","params":{"min":1,"max":65535}}"#),
    )]
    pub port: u16,
    pub encryption: Option<MailEncryption>,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub username: Option<String>,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub password: Option<String>,
    #[validate(
        required.message("validation.required"),
        email.message("validation.email"),
        max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub from_address: String,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub from_name: Option<String>,
}

impl MailSettingInput {
    /// The server of the input, signing in with the saved password when the input leaves it empty.
    pub fn server(&self, saved: Option<&MailSetting>) -> SmtpServer {
        SmtpServer {
            host: self.host.trim().to_owned(),
            port: self.port,
            encryption: self.encryption,
            username: filled(&self.username),
            password: filled(&self.password).or_else(|| saved.and_then(MailSetting::secret).map(str::to_owned)),
        }
    }
}

fn filled(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    let settings = MailSetting::of(user.id).await?;

    Ok(Json(json!({ "data": settings.as_ref().map(MailSetting::data) })))
}

pub async fn update(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<MailSettingInput>,
) -> laravel::Result<Json<Value>> {
    let settings = save(&user, &input).await?;

    Ok(Json(json!({
        "data": settings.data(),
        "message": "mail.messages.smtp_saved",
    })))
}

/// Keep the server of the input for the user, an empty password keeping the saved one.
pub async fn save(user: &User, input: &MailSettingInput) -> laravel::Result<MailSetting> {
    let saved = MailSetting::of(user.id).await?;
    let server = input.server(saved.as_ref());
    let from_address = input.from_address.trim().to_owned();
    let from_name = filled(&input.from_name);

    Ok(match saved {
        Some(mut settings) => {
            update!(settings {
                host: server.host,
                port: i32::from(server.port),
                encryption: server.encryption,
                username: server.username,
                password: server.password,
                from_address,
                from_name,
            })
            .await?;

            settings
        }
        None => {
            create!(MailSetting {
                user_id: user.id,
                host: server.host,
                port: i32::from(server.port),
                encryption: server.encryption,
                username: server.username,
                password: server.password,
                from_address,
                from_name,
            })
            .await?
        }
    })
}
