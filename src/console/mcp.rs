//! The MCP server of opendb, which an MCP client starts, and the tokens that open it, managed from the terminal.

use laravel::console::{Choice, Console, command};
use laravel::time::Dates;
use rmcp::ServiceExt;

use crate::console::account;
use crate::lang::Locale;
use crate::mcp::server::OpenDbServer;
use crate::mcp::{self, AccessFailure, TOKEN_VARIABLE};
use crate::models::McpToken;

/// Start the MCP server of opendb for an MCP client, with the token of OPENDB_MCP_TOKEN.
///
/// Started by an MCP client, never by hand: the token comes from the environment of the client, so that it stays out of
/// the arguments of the process. Standard output belongs to the protocol, so a refusal is only written on the error
/// output, before the server starts.
#[command("mcp:serve", long_running)]
pub async fn serve(console: &mut Console) -> laravel::Result<u8> {
    let session = match mcp::authenticate(std::env::var(TOKEN_VARIABLE).ok().as_deref()).await {
        Ok(session) => session,
        Err(AccessFailure::Refused(error)) => {
            console.error(error.message(Locale::of_system()));

            return Ok(1);
        }
        Err(AccessFailure::Database(error)) => return Err(error),
    };

    let running = OpenDbServer::new(session)
        .await?
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    running
        .waiting()
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    Ok(0)
}

/// Create an MCP token giving an external agent read-only access to a project.
#[command("mcp:token-create")]
pub async fn token_create(
    /// The name of the token, e.g. the name of the MCP client; asked if not given.
    label: Option<String>,
    /// The identifier or the name of the project; asked if not given.
    #[arg(long)]
    project: Option<String>,
    /// The name of your account; asked if not given.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(user) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };
    let Some(project) = account::choose_project(console, &user, project, locale).await? else {
        return Ok(1);
    };
    let label = match label {
        Some(label) => label,
        None => {
            console
                .ask(locale.message("mcp.fields.name", &[]))
                .required(true)
                .await?
        }
    };

    let plain_token = match mcp::issue(&user, &project, &label).await {
        Ok((_, plain_token)) => plain_token,
        Err(AccessFailure::Refused(error)) => {
            console.error(error.message(locale));

            return Ok(1);
        }
        Err(AccessFailure::Database(error)) => return Err(error),
    };
    let config = serde_json::to_string_pretty(&mcp::client_config(&project, &plain_token))
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    console.success(locale.message("mcp.messages.created", &[("project", &project.name)]));
    console.warn(locale.message("mcp.messages.shown_once", &[]));
    console.line(plain_token);
    console.info(locale.message("mcp.messages.client_config", &[]));
    console.line(config);

    Ok(0)
}

/// List your MCP tokens.
#[command("mcp:token-list")]
pub async fn token_list(
    /// The name of your account; asked if not given.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(user) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };
    let tokens = mcp::tokens_of(&user).await?;

    if tokens.is_empty() {
        console.info(locale.message("mcp.messages.no_tokens", &[]));

        return Ok(0);
    }

    let never_used = locale.message("mcp.messages.never_used", &[]);

    console.table(
        ["id", "name", "project", "created_at", "last_used_at"]
            .map(|field| locale.message(&format!("mcp.fields.{field}"), &[])),
        tokens.iter().map(|token| {
            [
                token.id.clone(),
                token.name.clone(),
                token
                    .project
                    .as_ref()
                    .map(|project| project.name.clone())
                    .unwrap_or_default(),
                token.created_at.format("%Y-%m-%d %H:%M:%S"),
                token
                    .last_used_at
                    .map_or_else(|| never_used.clone(), |moment| moment.format("%Y-%m-%d %H:%M:%S")),
            ]
        }),
    );

    Ok(0)
}

/// Revoke one of your MCP tokens.
#[command("mcp:token-revoke")]
pub async fn token_revoke(
    /// The identifier of the token; asked if not given.
    token: Option<String>,
    /// Revoke without asking for confirmation.
    #[arg(long)]
    force: bool,
    /// The name of your account; asked if not given.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(user) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };

    let id = match token {
        Some(id) => id,
        None => {
            let tokens = mcp::tokens_of(&user).await?;

            if tokens.is_empty() {
                console.info(locale.message("mcp.messages.no_tokens", &[]));

                return Ok(0);
            }

            console
                .choice(
                    locale.message("mcp.fields.token", &[]),
                    tokens
                        .iter()
                        .map(|token| {
                            let project = token.project.as_ref().map_or("", |project| project.name.as_str());

                            Choice::new(token.id.clone(), format!("{} ({project})", token.name))
                        })
                        .collect::<Vec<_>>(),
                )
                .await?
        }
    };

    let Some(token) = McpToken::find_of_user(user.id, &id).await? else {
        console.error(locale.message("mcp.errors.token_not_found", &[("token", &id)]));

        return Ok(1);
    };

    if !force
        && !console
            .confirm(locale.message("mcp.questions.revoke", &[("name", &token.name)]))
            .default(false)
            .await?
    {
        return Ok(0);
    }

    let name = token.name.clone();

    token.delete().await?;
    console.success(locale.message("mcp.messages.revoked", &[("name", &name)]));

    Ok(0)
}
