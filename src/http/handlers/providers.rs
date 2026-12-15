//! The AI providers of the instance: the key connecting each one, and the models the user offers in the chat.

use laravel::db::Json as JsonColumn;
use laravel::http::Json;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::Serialize;
use serde_json::{Value, json};

use crate::ai::catalog::{self, CatalogError};
use crate::models::{AiModel, Lab, Provider};

/// A provider as the settings show it, without its key.
#[derive(Serialize)]
pub struct ProviderData {
    id: String,
    label: String,
    icon: String,
    api_url: Option<String>,
    models: Vec<AiModel>,
    custom_openai_compatible: bool,
    is_connected: bool,
}

impl From<&Provider> for ProviderData {
    fn from(provider: &Provider) -> Self {
        ProviderData {
            id: provider.id.clone(),
            label: provider.label.clone(),
            icon: provider.icon(),
            api_url: provider.api_url.clone(),
            models: provider.listed_models().to_vec(),
            custom_openai_compatible: provider.custom_openai_compatible,
            is_connected: provider.is_connected(),
        }
    }
}

/// A message of the settings naming the provider, translated by the page.
fn message(key: &str, provider: &Provider) -> Value {
    json!({ "key": key, "params": { "provider": provider.label } })
}

/// The providers in the order of [`Lab::ALL`], then those of the user by name.
pub async fn index() -> laravel::Result<Json<Value>> {
    let mut providers = Provider::query().get().await?;

    providers.sort_by_key(Provider::rank);

    let data: Vec<ProviderData> = providers.iter().map(ProviderData::from).collect();

    Ok(Json(json!({ "data": data })))
}

/// The key of a provider of opendb, and the address of an Ollama.
#[laravel::input]
#[validate(authenticated)]
pub struct Connection {
    pub api_key: Option<String>,
    #[validate(url.message("validation.url"))]
    pub api_url: Option<String>,
}

/// Connects the provider once its API lists its models with the key: the models already offered in the chat stay so.
pub async fn connect(mut provider: Provider, Valid(input): Valid<Connection>) -> laravel::Result<Json<Value>> {
    connect_provider(&mut provider, input).await?;

    Ok(Json(
        json!({ "message": message("settings.providers.messages.connected", &provider) }),
    ))
}

/// Connect a provider of opendb with the key of the input, and the address of an Ollama, once its API lists its models;
/// the console connects them through it too.
pub async fn connect_provider(provider: &mut Provider, input: Connection) -> laravel::Result<()> {
    let Some(lab) = provider.lab() else {
        return Err(laravel::abort(404));
    };
    let api_key = input.api_key.map(|key| key.trim().to_string()).unwrap_or_default();
    let api_url = match lab {
        Lab::Ollama => input.api_url.filter(|url| !url.is_empty()).or(provider.api_url.clone()),
        _ => provider.api_url.clone(),
    };

    if lab.requires_api_key() && api_key.is_empty() {
        invalid!(api_key => "validation.required");
    }

    if lab == Lab::Ollama && api_url.is_none() {
        invalid!(api_url => "validation.required");
    }

    let base_url = api_url.as_deref().unwrap_or(lab.default_url());
    let refused_field = if lab == Lab::Ollama { "api_url" } else { "api_key" };
    let models = listed_models(provider, lab, base_url, &api_key, refused_field).await?;

    update!(provider {
        api_key: Some(api_key),
        api_url,
        models: Some(JsonColumn(models)),
    })
    .await
}

/// The models the API of the provider lists with the key, those already offered in the chat staying so. A refused key
/// is an error of `refused_field`.
async fn listed_models(
    provider: &Provider,
    lab: Lab,
    base_url: &str,
    api_key: &str,
    refused_field: &str,
) -> laravel::Result<Vec<AiModel>> {
    let mut models = match catalog::models(Some(lab), base_url, api_key).await {
        Ok(models) => models,
        Err(CatalogError::Refused) => {
            invalid!(refused_field.to_owned() => message("settings.providers.messages.invalid_key", provider).to_string())
        }
        Err(CatalogError::Failed(cause)) => {
            let message = json!({
                "key": "settings.providers.messages.connection_failed",
                "params": { "provider": provider.label, "error": cause },
            });

            invalid!(connection => message.to_string())
        }
    };

    if models.is_empty() {
        invalid!(connection => message("settings.providers.messages.no_models", provider).to_string());
    }

    for model in &mut models {
        model.active = provider
            .listed_models()
            .iter()
            .any(|known| known.id == model.id && known.active);
    }

    Ok(models)
}

/// Lists again the models of a connected provider of opendb with its key, for those it added or removed since: the
/// models offered in the chat stay so.
pub async fn refresh(mut provider: Provider) -> laravel::Result<Json<Value>> {
    let Some(lab) = provider.lab().filter(|_| provider.is_connected()) else {
        return Err(laravel::abort(404));
    };
    let base_url = provider.api_url.clone().unwrap_or_else(|| lab.default_url().to_owned());
    let models = listed_models(&provider, lab, &base_url, provider.secret_key(), "connection").await?;

    update!(provider {
        models: Some(JsonColumn(models))
    })
    .await?;

    Ok(Json(json!({
        "message": message("settings.providers.messages.refreshed", &provider),
        "models": provider.listed_models(),
    })))
}

/// A model of a provider of the user, by its id and the name the settings show.
#[laravel::input]
pub struct CustomModel {
    #[validate(
        required.message("validation.required"),
        max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub id: String,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub label: Option<String>,
}

/// A provider of the user, speaking the OpenAI API, with the models they use on it. Its id cannot be the one of a
/// provider of opendb.
#[laravel::input]
#[validate(authenticated)]
pub struct CustomProvider {
    #[validate(
        required.message("validation.required"),
        max_length(25).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
        regex(r"\A[a-z0-9_-]+\z").message("validation.regex"),
        not_one_of("anthropic", "openai", "gemini", "deepseek", "xai", "groq", "mistral", "openrouter", "ollama")
            .message("validation.not_in"),
        unique(Provider::id).message("validation.unique"),
    )]
    pub id: String,
    #[validate(
        required.message("validation.required"),
        max_length(25).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
        unique(Provider::label).message("validation.unique"),
    )]
    pub label: String,
    #[validate(
        required.message("validation.required"),
        url.message("validation.url"),
        max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub api_url: String,
    #[validate(required.message("validation.required"))]
    pub api_key: String,
    #[validate(min_items(1).message("validation.required"))]
    pub models: Vec<CustomModel>,
}

/// Adds a provider of the user, connected with the models they listed, each one offered in the chat.
pub async fn store(Valid(input): Valid<CustomProvider>) -> laravel::Result<Json<Value>> {
    let mut seen = std::collections::HashSet::new();

    for (index, model) in input.models.iter().enumerate() {
        if !seen.insert(model.id.trim()) {
            invalid!(format!("models.{index}.id") => "validation.distinct");
        }
    }

    let models: Vec<AiModel> = input
        .models
        .iter()
        .map(|model| AiModel {
            id: model.id.trim().to_string(),
            label: model
                .label
                .as_deref()
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .unwrap_or(model.id.trim())
                .to_string(),
            context_window: None,
            modalities: Vec::new(),
            active: true,
        })
        .collect();

    let provider = create!(Provider {
        id: input.id,
        label: input.label,
        api_key: Some(input.api_key),
        api_url: Some(input.api_url.trim_end_matches('/').to_string()),
        models: Some(JsonColumn(models)),
        custom_openai_compatible: true,
    })
    .await?;

    Ok(Json(
        json!({ "message": message("settings.providers.messages.connected", &provider) }),
    ))
}

/// Forgets the key and the models of a provider of opendb, and removes a provider of the user: its models were only
/// known from them, who add it again to reconnect it.
pub async fn disconnect(provider: Provider) -> laravel::Result<Json<Value>> {
    let reply = json!({ "message": message("settings.providers.messages.disconnected", &provider) });

    disconnect_provider(provider).await?;

    Ok(Json(reply))
}

/// Forget the key and the models of a provider of opendb, or remove a provider of the user.
pub async fn disconnect_provider(provider: Provider) -> laravel::Result<()> {
    if provider.lab().is_none() {
        provider.delete().await?;
    } else {
        let mut provider = provider;

        update!(provider {
            api_key: None,
            models: None
        })
        .await?;
    }

    Ok(())
}

/// Offer exactly these models of the provider in the chat; an id it does not list is left out.
pub async fn activate_models(provider: &mut Provider, ids: &[String]) -> laravel::Result<()> {
    let models: Vec<AiModel> = provider
        .listed_models()
        .iter()
        .cloned()
        .map(|mut model| {
            model.active = ids.contains(&model.id);

            model
        })
        .collect();

    update!(provider {
        models: Some(JsonColumn(models))
    })
    .await
}

#[laravel::query]
pub struct ModelChoice {
    #[serde(rename = "modelId")]
    model_id: String,
}

/// Offers a model of the provider in the chat, or stops offering it.
pub async fn toggle_model(mut provider: Provider, Query(choice): Query<ModelChoice>) -> laravel::Result<Json<Value>> {
    let mut models = provider.listed_models().to_vec();
    let Some(model) = models.iter_mut().find(|model| model.id == choice.model_id) else {
        invalid!(modelId => "validation.exists");
    };

    model.active = !model.active;
    let status = model.active;

    update!(provider {
        models: Some(JsonColumn(models))
    })
    .await?;

    Ok(Json(json!({ "status": status })))
}
