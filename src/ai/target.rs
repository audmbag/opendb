//! Where a model of a provider answers, through the protocol of its provider.

use genai::adapter::AdapterKind;
use genai::chat::{ChatOptions, ReasoningEffort};
use genai::resolver::{AuthData, Endpoint};
use genai::{ModelIden, ServiceTarget};
use laravel::prelude::Enum;
use serde::{Deserialize, Serialize};

use crate::models::{Lab, Provider};

/// How hard the user asks the model to think before answering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    /// The model thinks as its provider sets it by default.
    #[default]
    Default,
    High,
}

impl Provider {
    /// The model of the provider, reached at the address and with the key of the provider: nothing is read from the
    /// environment.
    pub fn service_target(&self, model: &str) -> ServiceTarget {
        // The adapters of genai join their paths to the address: it ends with a slash.
        let base_url = format!("{}/", self.base_url().trim_end_matches('/'));

        ServiceTarget {
            endpoint: Endpoint::from_owned(base_url),
            auth: AuthData::from_single(self.secret_key()),
            model: ModelIden::new(adapter_kind(self.lab(), model), model),
        }
    }
}

/// The protocol of the provider. OpenAI and Gemini answer some of their models through a newer API only.
fn adapter_kind(lab: Option<Lab>, model: &str) -> AdapterKind {
    let inferred = AdapterKind::from_model(model).ok();

    match lab {
        Some(Lab::Anthropic) => AdapterKind::Anthropic,
        Some(Lab::OpenAi) if inferred == Some(AdapterKind::OpenAIResp) => AdapterKind::OpenAIResp,
        Some(Lab::OpenAi) => AdapterKind::OpenAI,
        Some(Lab::Gemini) if inferred == Some(AdapterKind::GeminiIx) => AdapterKind::GeminiIx,
        Some(Lab::Gemini) => AdapterKind::Gemini,
        Some(Lab::DeepSeek) => AdapterKind::DeepSeek,
        Some(Lab::Xai) => AdapterKind::Xai,
        Some(Lab::Groq) => AdapterKind::Groq,
        Some(Lab::Mistral) => AdapterKind::Mistral,
        Some(Lab::OpenRouter) => AdapterKind::OpenRouter,
        Some(Lab::Ollama) => AdapterKind::Ollama,
        None => AdapterKind::OpenAI,
    }
}

impl Effort {
    /// The options of a request asking the model to think harder. A model rejecting them fails the whole request, so
    /// a model not known to support them thinks as its provider sets it by default. A local Ollama decides by itself
    /// whether its model thinks.
    pub fn chat_options(self, lab: Option<Lab>, model: &str) -> ChatOptions {
        let options = ChatOptions::default()
            .with_capture_usage(true)
            .with_normalize_reasoning_content(true);

        if self == Effort::Default {
            return options;
        }

        let thinks_harder = match lab {
            Some(Lab::Anthropic) => supports_adaptive_thinking(model),
            Some(Lab::Gemini) => model.starts_with("gemini-3") || model.starts_with("gemini-4"),
            Some(Lab::OpenAi) => supports_openai_reasoning(model),
            Some(Lab::OpenRouter) => true,
            _ => false,
        };

        if thinks_harder {
            options.with_reasoning_effort(ReasoningEffort::High)
        } else {
            options
        }
    }
}

/// Claude models from 4.6 onwards think adaptively; older ones reject it.
fn supports_adaptive_thinking(model: &str) -> bool {
    let Some(version) = model
        .strip_prefix("claude-")
        .and_then(|rest| rest.split_once('-'))
        .map(|(_, version)| version)
    else {
        return false;
    };
    let mut numbers = version.split('-').map_while(|part| part.parse::<u32>().ok());
    let major = numbers.next();
    // A minor version has one or two digits: a longer number is the date of the model.
    let minor = numbers.next().filter(|minor| *minor < 100).unwrap_or(0);

    major.is_some_and(|major| (major, minor) >= (4, 6))
}

fn supports_openai_reasoning(model: &str) -> bool {
    (model.starts_with("gpt-5") && !model.starts_with("gpt-5-chat"))
        || model.starts_with("gpt-6")
        || ["o1", "o3", "o4"].iter().any(|prefix| model.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recent_claude_models_think_adaptively() {
        assert!(supports_adaptive_thinking("claude-opus-4-6"));
        assert!(supports_adaptive_thinking("claude-sonnet-5-5"));
        assert!(supports_adaptive_thinking("claude-opus-5"));
        assert!(!supports_adaptive_thinking("claude-sonnet-4-5-20250929"));
        assert!(!supports_adaptive_thinking("claude-sonnet-4-20250514"));
        assert!(!supports_adaptive_thinking("claude-3-haiku-20240307"));
    }

    #[test]
    fn a_provider_of_the_user_speaks_the_openai_api() {
        assert_eq!(adapter_kind(None, "claude-sonnet-5-5"), AdapterKind::OpenAI);
        assert_eq!(adapter_kind(Some(Lab::Ollama), "gpt-oss:20b"), AdapterKind::Ollama);
        assert_eq!(
            adapter_kind(Some(Lab::OpenRouter), "openai/gpt-5"),
            AdapterKind::OpenRouter
        );
    }
}
