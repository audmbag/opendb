//! The models a provider offers, read from its own API: genai only knows their names, while the settings show the size
//! of their context and what they read.

use laravel::http::client::{self, Error, PendingRequest, Response};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{AiModel, Lab};

/// Why the models of a provider could not be listed.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    /// The provider refused the key, or the address is not the one of its API.
    #[error("the provider refused the key")]
    Refused,
    /// The provider did not answer, or answered with an error of its own.
    #[error("{0}")]
    Failed(String),
}

impl From<Error> for CatalogError {
    fn from(error: Error) -> Self {
        match error {
            Error::Status(response) if is_refusal(&response) => CatalogError::Refused,
            error => CatalogError::Failed(error.to_string()),
        }
    }
}

fn is_refusal(response: &Response) -> bool {
    [400, 401, 403, 404].contains(&response.status().as_u16())
}

/// The models of the provider at the address, each one off until the user offers it in the chat. `lab` is `None` for
/// a provider of the user, which speaks the OpenAI API.
pub async fn models(lab: Option<Lab>, base_url: &str, api_key: &str) -> Result<Vec<AiModel>, CatalogError> {
    let api = client::base_url(base_url.trim_end_matches('/'))
        .accept_json()
        .timeout(15.seconds())
        .ensure_successful();

    let mut models = match lab {
        Some(Lab::Anthropic) => anthropic(api, api_key).await?,
        Some(Lab::Gemini) => gemini(api, api_key).await?,
        Some(Lab::Ollama) => ollama(api, api_key).await?,
        Some(Lab::OpenRouter) => open_router(api, api_key).await?,
        _ => openai(api, api_key).await?,
    };

    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);

    Ok(models)
}

fn model(id: &str, label: Option<&str>, context_window: Option<u64>, modalities: Vec<String>) -> AiModel {
    AiModel {
        id: id.to_string(),
        label: label.filter(|label| !label.is_empty()).unwrap_or(id).to_string(),
        context_window,
        modalities,
        active: false,
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// Anthropic pages its models with `after_id` and `has_more`, behind the headers of its own.
async fn anthropic(api: PendingRequest, api_key: &str) -> Result<Vec<AiModel>, CatalogError> {
    let api = api
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01");
    let mut models = Vec::new();
    let mut after: Option<String> = None;

    loop {
        let mut request = api.get("/models").query([("limit", "1000")]);

        if let Some(after) = &after {
            request = request.query([("after_id", after.as_str())]);
        }

        let page: Value = request.await?.json()?;

        for item in page["data"].as_array().into_iter().flatten() {
            let Some(id) = item["id"].as_str() else { continue };
            let reads_images = item["capabilities"]["image_input"]["supported"].as_bool() != Some(false);
            let modalities = if reads_images {
                vec!["text", "image"]
            } else {
                vec!["text"]
            };

            models.push(model(
                id,
                item["display_name"].as_str(),
                item["max_input_tokens"].as_u64(),
                modalities.into_iter().map(str::to_string).collect(),
            ));
        }

        after = page["last_id"].as_str().map(str::to_string);

        if page["has_more"].as_bool() != Some(true) || after.is_none() {
            return Ok(models);
        }
    }
}

/// Gemini pages its models with `pageToken`. Only the models that answer a conversation are kept: the others embed
/// texts or draw images.
async fn gemini(api: PendingRequest, api_key: &str) -> Result<Vec<AiModel>, CatalogError> {
    let api = api.header("x-goog-api-key", api_key);
    let mut models = Vec::new();
    let mut token: Option<String> = None;

    loop {
        let mut request = api.get("/models").query([("pageSize", "1000")]);

        if let Some(token) = &token {
            request = request.query([("pageToken", token.as_str())]);
        }

        let page: Value = request.await?.json()?;

        for item in page["models"].as_array().into_iter().flatten() {
            let Some(name) = item["name"].as_str() else { continue };

            if !strings(&item["supportedGenerationMethods"])
                .iter()
                .any(|method| method == "generateContent")
            {
                continue;
            }

            let id = name.strip_prefix("models/").unwrap_or(name);

            models.push(model(
                id,
                item["displayName"].as_str(),
                item["inputTokenLimit"].as_u64(),
                Vec::new(),
            ));
        }

        token = page["nextPageToken"]
            .as_str()
            .filter(|token| !token.is_empty())
            .map(str::to_string);

        if token.is_none() {
            return Ok(models);
        }
    }
}

/// The models pulled on an Ollama, local or remote, with the size of their context and whether they read images, asked
/// of each one at once.
async fn ollama(api: PendingRequest, api_key: &str) -> Result<Vec<AiModel>, CatalogError> {
    let api = if api_key.is_empty() { api } else { api.token(api_key) };
    let tags: Value = api.get("/api/tags").await?.json()?;
    let mut details = Vec::new();

    for item in tags["models"].as_array().into_iter().flatten() {
        let Some(id) = item["model"].as_str().or(item["name"].as_str()) else {
            continue;
        };
        let label = item["name"].as_str().map(str::to_string);
        let show = api.post("/api/show").json(json!({ "model": id }));
        let id = id.to_string();

        details.push(laravel::task::spawn(async move {
            // A model whose details cannot be read is still listed, with what it reads unknown.
            let show: Value = match show.await {
                Ok(response) => response.json().unwrap_or_default(),
                Err(_) => Value::Null,
            };

            ollama_model(&id, label.as_deref(), &show)
        }));
    }

    let mut models = Vec::new();

    for model in details {
        models.push(model.await.map_err(|error| CatalogError::Failed(error.to_string()))?);
    }

    Ok(models)
}

/// A model of Ollama from what `/api/show` tells of it: its capabilities, and the context length of its architecture.
fn ollama_model(id: &str, label: Option<&str>, show: &Value) -> AiModel {
    let capabilities = strings(&show["capabilities"]);
    let modalities = match capabilities.is_empty() {
        true => Vec::new(),
        false if capabilities.iter().any(|capability| capability == "vision") => vec!["text", "image"],
        false => vec!["text"],
    };
    let context_window = show["model_info"].as_object().and_then(|info| {
        info.iter()
            .find(|(key, _)| key.ends_with(".context_length"))
            .and_then(|(_, length)| length.as_u64())
    });

    model(
        id,
        label,
        context_window,
        modalities.into_iter().map(str::to_string).collect(),
    )
}

/// The OpenAI API, also spoken by DeepSeek, xAI, Groq, Mistral and the providers of the user.
async fn openai(api: PendingRequest, api_key: &str) -> Result<Vec<AiModel>, CatalogError> {
    let list: Value = api.token(api_key).get("/models").await?.json()?;

    Ok(list["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| Some(model(item["id"].as_str()?, None, None, Vec::new())))
        .collect())
}

/// OpenRouter lists its models to anyone, with the size of their context and what they read: the key is checked on
/// its own, since the list alone would accept any key.
async fn open_router(api: PendingRequest, api_key: &str) -> Result<Vec<AiModel>, CatalogError> {
    let api = api.token(api_key);

    api.get("/key").await?;

    let list: Value = api.get("/models").await?.json()?;

    Ok(list["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(model(
                item["id"].as_str()?,
                item["name"].as_str(),
                item["context_length"].as_u64(),
                strings(&item["architecture"]["input_modalities"]),
            ))
        })
        .collect())
}
