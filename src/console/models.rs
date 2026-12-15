//! The AI models offered in the chat, listed from the terminal, like the list of the models of the settings.

use laravel::console::{Console, command};

use crate::console::account;
use crate::lang::Locale;
use crate::models::Provider;

/// List the AI models the user activated on their connected providers.
#[command("ai:models")]
pub async fn list(
    /// Limit output to a single provider (e.g. openai).
    provider: Option<String>,
    /// Output raw JSON instead of a table.
    #[arg(long)]
    json: bool,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();

    if account::authenticate(console, name, locale).await?.is_none() {
        return Ok(1);
    }

    let models: Vec<_> = Provider::active_models()
        .await?
        .into_iter()
        .filter(|model| provider.as_ref().is_none_or(|provider| model.provider == *provider))
        .collect();

    if models.is_empty() {
        console.warn(locale.message("console.no_model", &[]));

        return Ok(0);
    }

    if json {
        console.line(serde_json::to_string_pretty(&models).map_err(|error| laravel::Error::msg(error.to_string()))?);

        return Ok(0);
    }

    console.table(
        ["provider", "id", "name", "context"].map(|column| locale.message(&format!("console.models.{column}"), &[])),
        models.into_iter().map(|model| {
            [
                model.provider,
                model.id,
                model.label,
                model
                    .context_window
                    .map_or_else(|| "—".to_owned(), |context| locale.number(context)),
            ]
        }),
    );

    Ok(0)
}
