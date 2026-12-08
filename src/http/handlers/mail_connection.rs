//! The test of an SMTP server as the user filled it, before saving it.

use laravel::auth::Authenticated;
use laravel::http::Json;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::http::handlers::mail_settings::MailSettingInput;
use crate::mail;
use crate::models::{MailSetting, User};

/// Connect and sign in to the server of the input, without saving it. An empty password tries the saved one.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<MailSettingInput>,
) -> laravel::Result<Json<Value>> {
    let saved = MailSetting::of(user.id).await?;

    Ok(Json(match mail::test_connection(&input.server(saved.as_ref())).await {
        Ok(()) => json!({ "success": true, "message": "mail.messages.smtp_connected" }),
        Err(error) => json!({ "success": false, "message": error }),
    }))
}
