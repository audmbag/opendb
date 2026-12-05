//! A turn of a conversation: the agent answers the last message of the user, with the whole conversation as its
//! history. The history is read from the database, never from the page.

use genai::Client;
use genai::chat::{ChatMessage, ChatRequest, ChatStreamEvent, ContentPart, MessageContent};
use laravel::db::Json;
use laravel::model::create;
use laravel::stream::StreamExt;

use crate::ai::answers::Running;
use crate::ai::failure;
use crate::ai::target::Effort;
use crate::ai::ui_stream::UiStream;
use crate::models::{Conversation, ConversationMessage, MessagePart, MessageStatus, Provider, Role, TokenUsage};

pub struct Turn {
    pub conversation: Conversation,
    pub provider: Provider,
    pub model: String,
    pub effort: Effort,
    pub instructions: String,
}

/// How the answer ended.
enum Outcome {
    Completed,
    Cancelled,
    Failed(genai::Error),
}

impl Turn {
    /// Stream the answer of the agent. An answer the user stops keeps what was written until then, and is saved as
    /// cancelled; an answer the page stops reading goes on until its end. An answer the provider fails to finish is not
    /// saved: the user asks it again.
    pub async fn answer(self, running: Running, mut stream: UiStream) -> laravel::Result<()> {
        let messages = self.conversation.messages().await?;
        let request = ChatRequest::from_messages(history(&messages)).with_system(&self.instructions);
        let options = self.effort.chat_options(self.provider.lab(), &self.model);
        let answer = &running.answer;
        let client = Client::new()?;
        let mut usage = None;

        stream.start();

        let outcome = tokio::select! {
            response = client.exec_chat_stream(self.provider.service_target(&self.model), request, Some(&options)) => {
                match response {
                    Ok(response) => {
                        let mut events = response.stream;

                        loop {
                            let event = tokio::select! {
                                event = events.next() => event,
                                () = answer.cancelled() => break Outcome::Cancelled,
                            };

                            match event {
                                Some(Ok(ChatStreamEvent::Chunk(chunk))) => stream.text(&chunk.content),
                                Some(Ok(ChatStreamEvent::ReasoningChunk(chunk))) => stream.reasoning(&chunk.content),
                                Some(Ok(ChatStreamEvent::End(end))) => usage = end.captured_usage,
                                Some(Ok(_)) => {}
                                Some(Err(error)) => break Outcome::Failed(error),
                                None => break Outcome::Completed,
                            }
                        }
                    }
                    Err(error) => Outcome::Failed(error),
                }
            }
            () = answer.cancelled() => Outcome::Cancelled,
        };

        let status = match outcome {
            Outcome::Completed => {
                stream.finish(&self.provider.id, &self.model);
                MessageStatus::Completed
            }
            Outcome::Cancelled => MessageStatus::Cancelled,
            Outcome::Failed(error) => {
                tracing::warn!(provider = %self.provider.id, model = %self.model, "the answer failed: {error}");
                stream.fail(failure::message(&error));

                return Ok(());
            }
        };

        create!(ConversationMessage {
            conversation_id: self.conversation.id,
            role: Role::Assistant,
            parts: Json(stream.take_parts()),
            status,
            provider: Some(self.provider.id.clone()),
            model: Some(self.model.clone()),
            usage: usage.map(|usage| {
                Json(TokenUsage {
                    input_tokens: usage.prompt_tokens,
                    output_tokens: usage.completion_tokens,
                })
            }),
        })
        .await?;

        Ok(())
    }
}

/// The conversation as the model reads it, a message of the user with the files joined to it. A message without text,
/// such as an answer stopped before its first word, is left out, and the messages of a same role following each other
/// are joined: some providers refuse both.
pub fn history(messages: &[ConversationMessage]) -> Vec<ChatMessage> {
    let mut turns: Vec<(Role, String, Vec<ContentPart>)> = Vec::new();

    for message in messages {
        let text = message.text();

        if text.trim().is_empty() {
            continue;
        }

        let files = message.parts.iter().filter_map(file_content);

        match turns.last_mut() {
            Some((role, joined, joined_files)) if *role == message.role => {
                joined.push_str("\n\n");
                joined.push_str(&text);
                joined_files.extend(files);
            }
            _ => turns.push((message.role, text, files.collect())),
        }
    }

    turns
        .into_iter()
        .map(|(role, text, files)| match role {
            Role::User if files.is_empty() => ChatMessage::user(text),
            Role::User => ChatMessage::user(MessageContent::from_parts(
                std::iter::once(ContentPart::from_text(text))
                    .chain(files)
                    .collect::<Vec<_>>(),
            )),
            Role::Assistant => ChatMessage::assistant(text),
        })
        .collect()
}

/// A file joined to a message, as the provider receives it: a provider that cannot read its type skips or refuses it.
fn file_content(part: &MessagePart) -> Option<ContentPart> {
    let MessagePart::File {
        media_type, filename, ..
    } = part
    else {
        return None;
    };

    Some(ContentPart::from_binary_base64(
        media_type.clone(),
        part.base64_content()?,
        filename.clone(),
    ))
}
