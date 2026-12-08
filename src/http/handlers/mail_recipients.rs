//! The addresses each user allows the agent to send a mail to.

use laravel::auth::Authenticated;
use laravel::http::{Created, Json};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::models::{MailRecipient, RecipientFailure, User};

#[laravel::input]
#[validate(authenticated)]
pub struct MailRecipientInput {
    #[validate(
        required.message("validation.required"),
        email.message("validation.email"),
        max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub email: String,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub name: Option<String>,
}

#[derive(Deserialize)]
pub struct RecipientKey {
    recipient: u64,
}

pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    Ok(Json(json!({ "data": MailRecipient::of_user(user.id).await? })))
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<MailRecipientInput>,
) -> laravel::Result<Created<Value>> {
    match MailRecipient::add(user.id, &input.email, input.name.as_deref()).await {
        Ok(recipient) => Ok(Created(json!({ "data": recipient }))),
        Err(RecipientFailure::Refused(error)) => {
            invalid!(email => json!({ "key": error.key(), "params": { "email": error.email() } }).to_string())
        }
        Err(RecipientFailure::Database(error)) => Err(error),
    }
}

/// Remove a recipient of the user: any other is unknown here.
pub async fn destroy(
    Params(key): Params<RecipientKey>,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<Json<Value>> {
    MailRecipient::query()
        .filter(MailRecipient::user_id.eq(user.id))
        .filter(MailRecipient::id.eq(key.recipient))
        .first_or_fail()
        .await?
        .delete()
        .await?;

    Ok(Json(json!({ "success": true })))
}
