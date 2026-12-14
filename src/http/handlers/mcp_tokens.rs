//! The tokens the user gives external agents to reach a project through the MCP server.

use laravel::auth::Authenticated;
use laravel::http::{Created, Json};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::validation::invalid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp::{self, AccessFailure};
use crate::models::{McpToken, Project, User};

#[laravel::input]
#[validate(authenticated)]
pub struct McpTokenInput {
    #[validate(
        required.message("validation.required"),
        max_length(120).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub name: String,
    #[validate(required.message("validation.required"))]
    pub project_id: String,
}

#[derive(Deserialize)]
pub struct TokenKey {
    mcp_token: String,
}

pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    Ok(Json(json!({ "data": mcp::tokens_of(&user).await? })))
}

/// The token in clear and the entry of the MCP client are only sent here: only the hash of the token is kept.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<McpTokenInput>,
) -> laravel::Result<Created<Value>> {
    let project = match input.project_id.parse::<Ulid>() {
        Ok(id) => Project::find(id).await?,
        Err(_) => None,
    };
    let Some(project) = project else {
        invalid!(project_id => "validation.exists");
    };

    let (token, plain_token) = match mcp::issue(&user, &project, &input.name).await {
        Ok(issued) => issued,
        Err(AccessFailure::Refused(error)) => invalid!(project_id => error.translatable()),
        Err(AccessFailure::Database(error)) => return Err(error),
    };
    let entry = mcp::tokens_of(&user)
        .await?
        .into_iter()
        .find(|entry| entry.id == token.id);

    Ok(Created(json!({
        "data": entry,
        "token": plain_token,
        "config": mcp::client_config(&project, &plain_token),
    })))
}

/// Revoke a token of the user: any other is unknown here.
pub async fn destroy(
    Params(key): Params<TokenKey>,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<Json<Value>> {
    let Some(token) = McpToken::find_of_user(user.id, &key.mcp_token).await? else {
        return Err(laravel::abort(404));
    };
    let name = token.name.clone();

    token.delete().await?;

    Ok(Json(
        json!({ "message": { "key": "mcp.messages.revoked", "params": { "name": name } } }),
    ))
}
