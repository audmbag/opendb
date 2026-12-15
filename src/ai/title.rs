//! The title of a new conversation, written by the model the user chose, away from the request starting it: the
//! conversation opens at once, and its title shows as soon as the provider has answered.

use std::time::Instant;

use genai::Client;
use genai::chat::{ChatMessage, ChatOptions, ChatRequest};
use laravel::model::update;
use laravel::prelude::*;

use crate::ai::usage::Run;
use crate::models::{AiFeature, Conversation, Provider};

const INSTRUCTIONS: &str = "Generate a concise 3-5 word title for a conversation that starts with the given message. \
    Use the same language as the message. Respond with only the title, no quotes or punctuation.";

/// The longest title, in characters.
const MAX_LENGTH: usize = 100;

/// Title the conversation. It always ends up with one, so the pages waiting for it stop waiting: its first message
/// stands for it when the provider fails or answers nothing, as a model spending its whole answer on reasoning does.
/// A title the user wrote in the meantime is kept.
pub async fn generate(
    conversation: Conversation,
    message: String,
    provider: Provider,
    model: String,
) -> laravel::Result<()> {
    let title = ask(&provider, &model, &message)
        .await
        .and_then(|answer| clean(&answer))
        .unwrap_or_else(|| from_message(&message));

    let untitled = Conversation::query()
        .filter(Conversation::id.eq(conversation.id))
        .filter(Conversation::title.is_null());

    update!(untitled { title: Some(title) }).await?;

    Ok(())
}

/// The answer of the model, counted in the usage even when it fails or takes too long.
async fn ask(provider: &Provider, model: &str, message: &str) -> Option<String> {
    let request = ChatRequest::default()
        .with_system(INSTRUCTIONS)
        .append_message(ChatMessage::user(format!("The message :\n___\n{message}\n___")));
    let options = ChatOptions::default().with_normalize_reasoning_content(true);
    let run = Run::new(&provider.id, model, AiFeature::ConversationTitle);
    let started = Instant::now();
    let client = Client::new().ok()?;
    // A model writing the title may take its time: the page waits for it two minutes at most.
    let response = laravel::task::timeout(
        90.seconds(),
        client.exec_chat(provider.service_target(model), request, Some(&options)),
    )
    .await;

    match response {
        Ok(Ok(response)) => {
            run.answered(started, Some(&response.usage)).await;

            response.into_first_text()
        }
        Ok(Err(_)) | Err(_) => {
            run.failed(started).await;

            None
        }
    }
}

/// The title a conversation bears when the model gives none: its first message, on one line.
pub fn from_message(message: &str) -> String {
    message.squish().limit(MAX_LENGTH)
}

/// The first line the model wrote, without the quotes, the Markdown or the final dot it may add anyway. A model
/// sometimes goes on after the title, to correct itself for instance.
fn clean(answer: &str) -> Option<String> {
    const TRIMMED: &[char] = &[
        ' ', '\t', '"', '\'', '`', '*', '#', '_', '«', '»', '“', '”', '‘', '’', '.', ':', ';',
    ];

    answer
        .lines()
        .map(|line| line.squish().trim_matches(TRIMMED).to_string())
        .find(|line| !line.is_empty())
        .map(|line| line.limit(MAX_LENGTH))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_keeps_the_first_line_without_its_decoration() {
        assert_eq!(
            clean("**« Ventes par mois »**.\nOr maybe: Sales").as_deref(),
            Some("Ventes par mois")
        );
        assert_eq!(
            clean("\n\n  ## Clients   fidèles\n").as_deref(),
            Some("Clients fidèles")
        );
        assert_eq!(clean("  \n\"\"\n"), None);
    }

    #[test]
    fn a_message_standing_for_the_title_is_put_on_one_line() {
        assert_eq!(
            from_message("Quels  clients\nont commandé ?"),
            "Quels clients ont commandé ?"
        );
    }
}
