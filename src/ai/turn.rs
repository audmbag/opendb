//! A turn of a conversation: the agent answers the last message of the user, with the whole conversation as its
//! history, calling its tools as long as it needs them. The history is read from the database, never from the page.

use std::collections::HashMap;

use genai::Client;
use genai::chat::{
    ChatMessage, ChatOptions, ChatRequest, ChatRole, ChatStreamEvent, ContentPart, MessageContent, StreamEnd, ToolCall,
    ToolResponse,
};
use laravel::db::Json;
use laravel::model::{create, update};
use laravel::stream::StreamExt;

use crate::ai::answers::Running;
use crate::ai::failure;
use crate::ai::target::Effort;
use crate::ai::tools::Toolbox;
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
    /// The calls to the model the answer may take, as the user chose in their settings.
    pub max_steps: usize,
}

/// Where the answer starts from.
pub enum Start {
    /// The agent answers the last message of the user.
    New,
    /// The answer that paused for the approval of some of its calls goes on, with what the user decided for each of
    /// them, by id.
    Resume {
        paused: Box<ConversationMessage>,
        decisions: HashMap<String, bool>,
    },
}

/// How the answer ended.
enum Outcome {
    Completed,
    Cancelled,
    /// Some calls wait for the user to approve them.
    Paused,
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

/// The answer of a tool call the user rejected. The model reads why the call did not run, and tells the user so,
/// rather than ending its answer without a word.
pub const REJECTED_CALL: &str = "The user rejected this tool call, so it did not run and nothing was changed. Do not \
try to reach the same result another way: tell the user the action was not done, and ask how they want to go on.";

/// The answer of a call still waiting for an approval when the user wrote again instead of deciding.
const UNANSWERED_CALL: &str = "The user did not answer the approval request of this tool call, so it did not run and \
nothing was changed.";

impl Turn {
    /// Stream the answer of the agent, the model being called again with the answers of the tools it called, until it
    /// writes its final text, takes all its steps, or calls a tool the user must approve first: the answer then pauses,
    /// and goes on once the user decides. An answer the user stops keeps what was written until then, and is saved as
    /// cancelled; an answer the page stops reading goes on until its end. An answer the provider fails to finish is not
    /// saved, the user asking it again, unless a tool already ran: what it changed stays known.
    pub async fn answer(mut self, running: Running, mut stream: UiStream, start: Start) -> laravel::Result<()> {
        let (paused, decisions) = match start {
            Start::New => (None, HashMap::new()),
            Start::Resume { paused, decisions } => (Some(*paused), decisions),
        };
        let earlier: Vec<ConversationMessage> = self
            .conversation
            .messages()
            .await?
            .into_iter()
            .filter(|message| paused.as_ref().is_none_or(|paused| paused.id != message.id))
            .collect();
        let mut request = ChatRequest::from_messages(history(&earlier))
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
        let mut replay: Vec<ChatMessage> = Vec::new();
        let mut steps = 0;

        stream.start();

        if let Some(paused) = &paused {
            replay = self.paused_replay(paused);
            steps = replay
                .iter()
                .filter(|message| message.role == ChatRole::Assistant)
                .count();
            usage = paused.usage.as_ref().map(|usage| usage.0.clone()).unwrap_or_default();

            for message in &replay {
                request = request.append_message(message.clone());
            }

            stream.continue_from(paused.parts.0.clone());

            for response in self.run_decided(&paused.parts, &decisions, &running, &mut stream).await {
                let response = ChatMessage::from(response);

                request = request.append_message(response.clone());
                replay.push(response);
            }
        }

        let outcome = loop {
            if running.answer.is_cancelled() {
                break Outcome::Cancelled;
            }

            if steps == self.max_steps {
                break Outcome::Completed;
            }

            if steps > 0 {
                stream.finish_step();
                stream.start_step();
            }

            steps += 1;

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
            let message = ChatMessage::assistant(content);

            request = request.append_message(message.clone());
            replay.push(message);

            for call in &calls {
                stream.tool_input_available(&call.call_id, &call.fn_name, &call.fn_arguments);
            }

            let mut waiting = Vec::new();

            for (index, call) in calls.iter().enumerate() {
                if let Some(reason) = self.toolbox.approval(&call.fn_name, &call.fn_arguments).await {
                    waiting.push((call, reason));

                    continue;
                }

                let output = tokio::select! {
                    output = self.toolbox.call_with_id(&call.call_id, &call.fn_name, &call.fn_arguments) => output,
                    () = running.answer.cancelled() => {
                        for stopped in calls[index..].iter().chain(waiting.iter().map(|(call, _)| *call)) {
                            stream.tool_error(&stopped.call_id, STOPPED_CALL);
                        }

                        break;
                    }
                };

                stream.tool_output(&call.call_id, &output);

                let response = ChatMessage::from(ToolResponse::new(&call.call_id, output));

                request = request.append_message(response.clone());
                replay.push(response);
            }

            if running.answer.is_cancelled() {
                break Outcome::Cancelled;
            }

            if !waiting.is_empty() {
                for (call, reason) in waiting {
                    stream.tool_approval_request(&call.call_id, &reason);
                }

                break Outcome::Paused;
            }
        };

        self.toolbox.close().await;

        let status = match outcome {
            Outcome::Completed => {
                stream.finish(&self.provider.id, &self.model);
                MessageStatus::Completed
            }
            Outcome::Paused => {
                stream.finish(&self.provider.id, &self.model);
                MessageStatus::Paused
            }
            Outcome::Cancelled => MessageStatus::Cancelled,
            Outcome::Failed(error) => {
                tracing::warn!(provider = %self.provider.id, model = %self.model, "the answer failed: {error}");
                stream.fail(failure::message(&error));

                if paused.is_none() && !stream.has_run_tools() {
                    return Ok(());
                }

                MessageStatus::Completed
            }
        };

        let has_usage = usage.input_tokens.is_some() || usage.output_tokens.is_some();
        let parts = Json(stream.take_parts());
        let replay = (status == MessageStatus::Paused).then_some(Json(replay));
        let usage = has_usage.then_some(Json(usage));

        match paused {
            Some(mut message) => {
                update!(message {
                    parts,
                    status,
                    provider: Some(self.provider.id.clone()),
                    model: Some(self.model.clone()),
                    usage,
                    replay,
                })
                .await?;
            }
            None => {
                create!(ConversationMessage {
                    conversation_id: self.conversation.id,
                    role: Role::Assistant,
                    parts,
                    status,
                    provider: Some(self.provider.id.clone()),
                    model: Some(self.model.clone()),
                    usage,
                    replay,
                })
                .await?;
            }
        }

        Ok(())
    }

    /// What the paused answer said until it paused, without the answers of the calls waiting for the user: as its
    /// provider wrote it when it goes on with the same provider, rebuilt from its parts otherwise, since another
    /// provider cannot read what the first one returned.
    fn paused_replay(&self, paused: &ConversationMessage) -> Vec<ChatMessage> {
        if let Some(replay) = &paused.replay
            && paused.provider.as_deref() == Some(self.provider.id.as_str())
        {
            return replay.0.clone();
        }

        let waiting: Vec<&str> = paused
            .parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Tool(tool) if tool.state == ToolState::ApprovalRequested => {
                    Some(tool.tool_call_id.as_str())
                }
                _ => None,
            })
            .collect();

        assistant_entries(&paused.parts)
            .into_iter()
            .flat_map(chat_messages)
            .filter(|message| {
                !message
                    .content
                    .tool_responses()
                    .iter()
                    .any(|response| waiting.contains(&response.call_id.as_str()))
            })
            .collect()
    }

    /// Run the calls the user approved, and answer those they rejected, in the order the model called them.
    async fn run_decided(
        &mut self,
        parts: &[MessagePart],
        decisions: &HashMap<String, bool>,
        running: &Running,
        stream: &mut UiStream,
    ) -> Vec<ToolResponse> {
        let waiting: Vec<&ToolPart> = parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Tool(tool) if tool.state == ToolState::ApprovalRequested => Some(tool),
                _ => None,
            })
            .collect();
        let mut responses = Vec::new();

        for (index, call) in waiting.iter().enumerate() {
            let id = &call.tool_call_id;

            if !decisions.get(id).copied().unwrap_or(false) {
                stream.tool_denied(id);
                responses.push(ToolResponse::new(id, REJECTED_CALL));

                continue;
            }

            stream.tool_approved(id);

            let output = tokio::select! {
                output = self.toolbox.call_with_id(id, call.tool_name(), &call.input) => output,
                () = running.answer.cancelled() => {
                    for stopped in &waiting[index..] {
                        stream.tool_error(&stopped.tool_call_id, STOPPED_CALL);
                        responses.push(ToolResponse::new(&stopped.tool_call_id, STOPPED_CALL));
                    }

                    break;
                }
            };

            stream.tool_output(id, &output);
            responses.push(ToolResponse::new(id, output));
        }

        responses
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
    match tool.state {
        ToolState::OutputDenied => REJECTED_CALL.to_owned(),
        ToolState::ApprovalRequested => UNANSWERED_CALL.to_owned(),
        _ => tool
            .output
            .clone()
            .or_else(|| tool.error_text.clone())
            .unwrap_or_else(|| STOPPED_CALL.to_owned()),
    }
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
