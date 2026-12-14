//! The calls an agent makes to its model, recorded one by one for the usage settings: the tokens of each, how long it
//! took, and whether it failed. A call the user stops is not recorded: the provider gives its tokens only at the end.

use std::time::Instant;

use genai::chat::Usage;
use laravel::model::create;

use crate::models::{AiFeature, UsageRecord};

pub mod statistics;

/// A run of an agent, from the request of the user to the end of its answer: its calls to the model share its id.
pub struct Run {
    provider: String,
    model: String,
    feature: AiFeature,
    invocation_id: String,
}

/// The tokens of a call, as genai gives them for every provider: the input counts what is read from the cache.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tokens {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    reasoning: i64,
}

impl From<&Usage> for Tokens {
    fn from(usage: &Usage) -> Self {
        let count = |value: Option<i32>| i64::from(value.unwrap_or(0).max(0));
        let prompt = usage.prompt_tokens_details.as_ref();
        let completion = usage.completion_tokens_details.as_ref();

        Self {
            input: count(usage.prompt_tokens),
            output: count(usage.completion_tokens),
            cache_read: count(prompt.and_then(|details| details.cached_tokens)),
            cache_write: count(prompt.and_then(|details| details.cache_creation_tokens)),
            reasoning: count(completion.and_then(|details| details.reasoning_tokens)),
        }
    }
}

impl Run {
    pub fn new(provider: &str, model: &str, feature: AiFeature) -> Self {
        Self {
            provider: provider.to_owned(),
            model: model.to_owned(),
            feature,
            invocation_id: laravel::str::uuid().to_string(),
        }
    }

    /// Record a call the model answered, started at `started`, with the tokens it used when the provider told them.
    pub async fn answered(&self, started: Instant, usage: Option<&Usage>) {
        self.record(started, usage.map(Tokens::from).unwrap_or_default(), false)
            .await;
    }

    /// Record a call the provider failed to answer.
    pub async fn failed(&self, started: Instant) {
        self.record(started, Tokens::default(), true).await;
    }

    /// A record that cannot be written is only logged: the answer of the agent goes on.
    async fn record(&self, started: Instant, tokens: Tokens, failed: bool) {
        let duration = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let recorded = create!(UsageRecord {
            provider: self.provider.clone(),
            model: self.model.clone(),
            feature: self.feature,
            invocation_id: Some(self.invocation_id.clone()),
            input_tokens: tokens.input,
            output_tokens: tokens.output,
            cache_read_input_tokens: tokens.cache_read,
            cache_write_input_tokens: tokens.cache_write,
            reasoning_tokens: tokens.reasoning,
            duration: Some(duration),
            failed,
            created_at: laravel::now().timestamp(),
        })
        .await;

        if let Err(error) = recorded {
            tracing::warn!(provider = %self.provider, model = %self.model, "the usage of a call was not recorded: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use genai::chat::{CompletionTokensDetails, PromptTokensDetails};

    use super::*;

    #[test]
    fn the_tokens_of_a_call_are_read_from_its_details() {
        let usage = Usage {
            prompt_tokens: Some(1200),
            prompt_tokens_details: Some(PromptTokensDetails {
                cached_tokens: Some(1000),
                cache_creation_tokens: Some(150),
                ..PromptTokensDetails::default()
            }),
            completion_tokens: Some(80),
            completion_tokens_details: Some(CompletionTokensDetails {
                reasoning_tokens: Some(50),
                ..CompletionTokensDetails::default()
            }),
            total_tokens: Some(1280),
        };

        assert_eq!(
            Tokens::from(&usage),
            Tokens {
                input: 1200,
                output: 80,
                cache_read: 1000,
                cache_write: 150,
                reasoning: 50
            }
        );
        assert_eq!(Tokens::from(&Usage::default()), Tokens::default());
    }
}
