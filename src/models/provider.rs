use laravel::auth::{Access, policy};
use laravel::crypt::Encrypted;
use laravel::db::Json;
use laravel::model::model;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::{ProjectPolicy, User};
use crate::privileges::{Privilege, PrivilegeSet};

/// The AI providers opendb knows how to talk to, each one through its own protocol. Any other provider is added by the
/// user and speaks the OpenAI API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lab {
    Anthropic,
    OpenAi,
    Gemini,
    DeepSeek,
    Xai,
    Groq,
    Mistral,
    OpenRouter,
    Ollama,
}

impl Lab {
    pub const ALL: [Lab; 9] = [
        Lab::Anthropic,
        Lab::OpenAi,
        Lab::Gemini,
        Lab::DeepSeek,
        Lab::Xai,
        Lab::Groq,
        Lab::Mistral,
        Lab::OpenRouter,
        Lab::Ollama,
    ];

    /// The id of the provider in the `providers` table, which also names its icon.
    pub fn id(self) -> &'static str {
        match self {
            Lab::Anthropic => "anthropic",
            Lab::OpenAi => "openai",
            Lab::Gemini => "gemini",
            Lab::DeepSeek => "deepseek",
            Lab::Xai => "xai",
            Lab::Groq => "groq",
            Lab::Mistral => "mistral",
            Lab::OpenRouter => "openrouter",
            Lab::Ollama => "ollama",
        }
    }

    pub fn from_id(id: &str) -> Option<Lab> {
        Lab::ALL.into_iter().find(|lab| lab.id() == id)
    }

    /// The name of the provider as it writes it itself.
    pub fn label(self) -> &'static str {
        match self {
            Lab::Anthropic => "Anthropic",
            Lab::OpenAi => "OpenAI",
            Lab::Gemini => "Gemini",
            Lab::DeepSeek => "DeepSeek",
            Lab::Xai => "xAI",
            Lab::Groq => "Groq",
            Lab::Mistral => "Mistral",
            Lab::OpenRouter => "OpenRouter",
            Lab::Ollama => "Ollama",
        }
    }

    /// Where the API of the provider answers, unless the user gives another address.
    pub fn default_url(self) -> &'static str {
        match self {
            Lab::Anthropic => "https://api.anthropic.com/v1",
            Lab::OpenAi => "https://api.openai.com/v1",
            Lab::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Lab::DeepSeek => "https://api.deepseek.com",
            Lab::Xai => "https://api.x.ai/v1",
            Lab::Groq => "https://api.groq.com/openai/v1",
            Lab::Mistral => "https://api.mistral.ai/v1",
            Lab::OpenRouter => "https://openrouter.ai/api/v1",
            Lab::Ollama => "http://localhost:11434",
        }
    }

    /// The address saved with a provider running on the machine of the user, shown in its form so it can be changed.
    pub fn local_url(self) -> Option<&'static str> {
        (self == Lab::Ollama).then_some(self.default_url())
    }

    /// A local Ollama answers without a key.
    pub fn requires_api_key(self) -> bool {
        self != Lab::Ollama
    }
}

/// A model of a provider, as its provider lists it, with whether the user offers it in the chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiModel {
    pub id: String,
    pub label: String,
    pub context_window: Option<u64>,
    /// What the model reads, such as `text` and `image`, when its provider tells it. An empty list is not known.
    #[serde(default)]
    pub modalities: Vec<String>,
    pub active: bool,
}

/// A model offered in the chat, with the provider holding it.
#[derive(Clone, Debug, Serialize)]
pub struct ActiveModel {
    pub provider: String,
    pub provider_label: String,
    pub id: String,
    pub label: String,
    pub context_window: Option<u64>,
}

#[model]
pub struct Provider {
    /// The id of a provider of [`Lab`], or the name the user gave to a provider of their own.
    pub id: String,
    pub label: String,
    /// Empty for a provider answering without a key, such as a local Ollama: a stored key, even empty, marks a
    /// provider as connected.
    #[serde(skip)]
    pub api_key: Option<Encrypted<String>>,
    pub api_url: Option<String>,
    pub models: Option<Json<Vec<AiModel>>>,
    #[default]
    pub custom_openai_compatible: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Provider {
    /// The protocol of the provider: `None` for a provider of the user, which speaks the OpenAI API.
    pub fn lab(&self) -> Option<Lab> {
        Lab::from_id(&self.id)
    }

    /// Where the provider stands in the lists: those of opendb in their order, then those of the user by name.
    pub fn rank(&self) -> (usize, String) {
        let rank = self
            .lab()
            .and_then(|lab| Lab::ALL.iter().position(|known| *known == lab));

        (rank.unwrap_or(Lab::ALL.len()), self.label.to_lowercase())
    }

    /// The models offered in the chat, of every connected provider, in the order of the providers.
    pub async fn active_models() -> laravel::Result<Vec<ActiveModel>> {
        let mut providers: Vec<Provider> = Provider::query()
            .get()
            .await?
            .into_iter()
            .filter(Provider::is_connected)
            .collect();

        providers.sort_by_key(Provider::rank);

        Ok(providers
            .iter()
            .flat_map(|provider| {
                provider
                    .listed_models()
                    .iter()
                    .filter(|model| model.active)
                    .map(|model| ActiveModel {
                        provider: provider.id.clone(),
                        provider_label: provider.label.clone(),
                        id: model.id.clone(),
                        label: model.label.clone(),
                        context_window: model.context_window,
                    })
            })
            .collect())
    }

    pub fn is_connected(&self) -> bool {
        self.api_key.is_some() && !self.listed_models().is_empty()
    }

    pub fn listed_models(&self) -> &[AiModel] {
        self.models.as_deref().map(Vec::as_slice).unwrap_or_default()
    }

    pub fn secret_key(&self) -> &str {
        self.api_key.as_deref().map(String::as_str).unwrap_or_default()
    }

    /// The address of its API: the one the user gave, otherwise the usual one of the provider.
    pub fn base_url(&self) -> &str {
        match (&self.api_url, self.lab()) {
            (Some(url), _) if !url.is_empty() => url,
            (_, Some(lab)) => lab.default_url(),
            _ => "",
        }
    }

    pub fn icon(&self) -> String {
        match self.lab() {
            Some(lab) => format!("/assets/providers/{}.svg", lab.id()),
            None => "/assets/providers/custom.svg".to_string(),
        }
    }
}

/// The AI providers and their API keys are shared by every user: only who holds MANAGE PROVIDERS may change them.
pub struct ProviderPolicy;

#[policy]
impl ProviderPolicy {
    pub async fn manage(user: &User) -> laravel::Result<Access> {
        Ok(ProjectPolicy::allowed(PrivilegeSet::of(user).await?.allows(
            Privilege::ManageProviders,
            None,
            None,
        )))
    }
}
