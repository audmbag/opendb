//! A turn of a conversation: the agent answers the last message of the user, with the whole conversation as its
//! history, calling its tools as long as it needs them. The history is read from the database, never from the page.

use genai::Client;
use genai::chat::{
    ChatMessage, ChatOptions, ChatRequest, ChatStreamEvent, ContentPart, MessageContent, StreamEnd, ToolCall,
    ToolResponse,
};
use laravel::db::Json;
use laravel::model::create;
use laravel::stream::StreamExt;

use crate::ai::answers::Running;
use crate::ai::failure;
use crate::ai::target::Effort;
use crate::ai::tools::{MAX_STEPS, Toolbox};
use crate::ai::ui_stream::UiStream;
use crate::models::{
    Conversation, ConversationMessage, MessagePart, MessageStatus, Provider, Role, TokenUsage, ToolPart, ToolState,
};

pub struct Turn {
    pub conversation: Conversation,
    pub provider: Provider,
    pub model: String,
    pub effort: Effort,
    pub instructions: String,
    pub toolbox: Toolbox,
}

/// How the answer ended.
enum Outcome {
    Completed,
    Cancelled,
    Failed(genai::Error),
}

/// How a call to the model ended.
enum StepOutcome {
    /// The model called tools: their answers go back to it.
    CalledTools(MessageContent),
    Answered,
    Cancelled,
    Failed(genai::Error),
}

/// The answer of a tool call the user stopped.
const STOPPED_CALL: &str = "The user stopped the answer before this tool answered.";

impl Turn {
    /// Stream the answer of the agent, the model being called again with the answers of the tools it called, until it
    /// writes its final text or takes all its steps. An answer the user stops keeps what was written until then, and is
    /// saved as cancelled; an answer the page stops reading goes on until its end. An answer the provider fails to
    /// finish is not saved: the user asks it again.
    pub async fn answer(mut self, running: Running, mut stream: UiStream) -> laravel::Result<()> {
        let messages = self.conversation.messages().await?;
        let mut request = ChatRequest::from_messages(history(&messages))
            .with_system(&self.instructions)
            .with_tools(self.toolbox.definitions());
        let options = self
            .effort
            .chat_options(self.provider.lab(), &self.model)
            .with_capture_content(true)
            .with_capture_tool_calls(true)
            .with_capture_reasoning_content(true);
        let client = Client::new()?;
        let mut usage = TokenUsage::default();
        let mut step = 1;

        stream.start();

        let outcome = loop {
            let content = match self
                .step(&client, &request, &options, &running, &mut stream, &mut usage)
                .await
            {
                StepOutcome::CalledTools(content) => content,
                StepOutcome::Answered => break Outcome::Completed,
                StepOutcome::Cancelled => break Outcome::Cancelled,
                StepOutcome::Failed(error) => break Outcome::Failed(error),
            };
            let calls: Vec<ToolCall> = content.tool_calls().into_iter().cloned().collect();

            request = request.append_message(ChatMessage::assistant(content));

            for call in &calls {
                stream.tool_input_available(&call.call_id, &call.fn_name, &call.fn_arguments);
            }

            for (index, call) in calls.iter().enumerate() {
                let output = tokio::select! {
                    output = self.toolbox.call(&call.fn_name, &call.fn_arguments) => output,
                    () = running.answer.cancelled() => {
                        for stopped in &calls[index..] {
                            stream.tool_error(&stopped.call_id, STOPPED_CALL);
                        }

                        break;
                    }
                };

                stream.tool_output(&call.call_id, &output);
                request = request.append_message(ToolResponse::new(&call.call_id, output));
            }

            if running.answer.is_cancelled() {
                break Outcome::Cancelled;
            }

            if step == MAX_STEPS {
                break Outcome::Completed;
            }

            step += 1;
            stream.finish_step();
            stream.start_step();
        };

        self.toolbox.close().await;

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

        let has_usage = usage.input_tokens.is_some() || usage.output_tokens.is_some();

        create!(ConversationMessage {
            conversation_id: self.conversation.id,
            role: Role::Assistant,
            parts: Json(stream.take_parts()),
            status,
            provider: Some(self.provider.id.clone()),
            model: Some(self.model.clone()),
            usage: has_usage.then_some(Json(usage)),
        })
        .await?;

        Ok(())
    }

    /// One call to the model, streamed to the page.
    async fn step(
        &self,
        client: &Client,
        request: &ChatRequest,
        options: &ChatOptions,
        running: &Running,
        stream: &mut UiStream,
        usage: &mut TokenUsage,
    ) -> StepOutcome {
        let answer = &running.answer;
        let target = self.provider.service_target(&self.model);

        let response = tokio::select! {
            response = client.exec_chat_stream(target, request.clone(), Some(options)) => response,
            () = answer.cancelled() => return StepOutcome::Cancelled,
        };

        let mut events = match response {
            Ok(response) => response.stream,
            Err(error) => return StepOutcome::Failed(error),
        };

        loop {
            let event = tokio::select! {
                event = events.next() => event,
                () = answer.cancelled() => return StepOutcome::Cancelled,
            };

            match event {
                Some(Ok(ChatStreamEvent::Chunk(chunk))) => stream.text(&chunk.content),
                Some(Ok(ChatStreamEvent::ReasoningChunk(chunk))) => stream.reasoning(&chunk.content),
                Some(Ok(ChatStreamEvent::ToolCallChunk(chunk))) if !chunk.tool_call.call_id.is_empty() => {
                    stream.tool_input_start(&chunk.tool_call.call_id, &chunk.tool_call.fn_name);
                }
                Some(Ok(ChatStreamEvent::End(end))) => return ended(end, usage),
                Some(Ok(_)) => {}
                Some(Err(error)) => return StepOutcome::Failed(error),
                None => return StepOutcome::Answered,
            }
        }
    }
}

/// The end of a call to the model: its tokens added to those of the answer, and the tools it called.
fn ended(end: StreamEnd, usage: &mut TokenUsage) -> StepOutcome {
    if let Some(step_usage) = &end.captured_usage {
        let add = |total: Option<i32>, more: Option<i32>| match (total, more) {
            (None, None) => None,
            (total, more) => Some(total.unwrap_or(0) + more.unwrap_or(0)),
        };

        usage.input_tokens = add(usage.input_tokens, step_usage.prompt_tokens);
        usage.output_tokens = add(usage.output_tokens, step_usage.completion_tokens);
    }

    match end.captured_content {
        Some(content) if !content.tool_calls().is_empty() => StepOutcome::CalledTools(content),
        _ => StepOutcome::Answered,
    }
}

/// A message of the conversation as the model reads it, before the messages of a same role following each other are
/// joined.
enum Entry {
    User {
        text: String,
        files: Vec<ContentPart>,
    },
    Assistant {
        text: String,
    },
    /// A round of tool calls of the agent, after the text it wrote first, and what the tools answered.
    ToolCalls {
        text: String,
        calls: Vec<ToolCall>,
        responses: Vec<ToolResponse>,
    },
}

/// The conversation as the model reads it: a message of the user with the files joined to it, an answer of the agent
/// with its rounds of tool calls. A message without text, such as an answer stopped before its first word, is left
/// out, and the messages of a same role following each other are joined: some providers refuse both.
pub fn history(messages: &[ConversationMessage]) -> Vec<ChatMessage> {
    let mut entries: Vec<Entry> = Vec::new();

    for message in messages {
        match message.role {
            Role::User => {
                let text = message.text();

                if text.trim().is_empty() {
                    continue;
                }

                let files: Vec<ContentPart> = message.parts.iter().filter_map(file_content).collect();

                match entries.last_mut() {
                    Some(Entry::User {
                        text: joined,
                        files: joined_files,
                    }) => {
                        joined.push_str("\n\n");
                        joined.push_str(&text);
                        joined_files.extend(files);
                    }
                    _ => entries.push(Entry::User { text, files }),
                }
            }
            Role::Assistant => {
                for entry in assistant_entries(&message.parts) {
                    match (entries.last_mut(), entry) {
                        (Some(Entry::Assistant { text: joined }), Entry::Assistant { text }) => {
                            joined.push_str("\n\n");
                            joined.push_str(&text);
                        }
                        (_, entry) => entries.push(entry),
                    }
                }
            }
        }
    }

    entries.into_iter().flat_map(chat_messages).collect()
}

/// The rounds of tool calls of an answer, then its final text. A call whose arguments the model had not finished
/// writing is left out; one the user stopped answers so.
fn assistant_entries(parts: &[MessagePart]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut responses = Vec::new();

    for part in parts {
        match part {
            MessagePart::Text { text: written } => {
                if !calls.is_empty() {
                    entries.push(Entry::ToolCalls {
                        text: std::mem::take(&mut text),
                        calls: std::mem::take(&mut calls),
                        responses: std::mem::take(&mut responses),
                    });
                }

                if !text.is_empty() {
                    text.push_str("\n\n");
                }

                text.push_str(written);
            }
            MessagePart::Tool(tool) if tool.state != ToolState::InputStreaming => {
                calls.push(ToolCall {
                    call_id: tool.tool_call_id.clone(),
                    fn_name: tool.tool_name().to_owned(),
                    fn_arguments: tool.input.clone(),
                    thought_signatures: None,
                });
                responses.push(ToolResponse::new(&tool.tool_call_id, tool_answer(tool)));
            }
            _ => {}
        }
    }

    if !calls.is_empty() {
        entries.push(Entry::ToolCalls { text, calls, responses });
    } else if !text.trim().is_empty() {
        entries.push(Entry::Assistant { text });
    }

    entries
}

fn tool_answer(tool: &ToolPart) -> String {
    tool.output
        .clone()
        .or_else(|| tool.error_text.clone())
        .unwrap_or_else(|| STOPPED_CALL.to_owned())
}

fn chat_messages(entry: Entry) -> Vec<ChatMessage> {
    match entry {
        Entry::User { text, files } if files.is_empty() => vec![ChatMessage::user(text)],
        Entry::User { text, files } => vec![ChatMessage::user(MessageContent::from_parts(
            std::iter::once(ContentPart::from_text(text))
                .chain(files)
                .collect::<Vec<_>>(),
        ))],
        Entry::Assistant { text } => vec![ChatMessage::assistant(text)],
        Entry::ToolCalls { text, calls, responses } => {
            let content = if text.trim().is_empty() {
                MessageContent::from_tool_calls(calls)
            } else {
                let mut content = MessageContent::from_text(text);

                content.extend(MessageContent::from_tool_calls(calls));
                content
            };

            std::iter::once(ChatMessage::assistant(content))
                .chain(responses.into_iter().map(ChatMessage::from))
                .collect()
        }
    }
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
