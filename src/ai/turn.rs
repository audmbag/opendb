//! A turn of a conversation: the agent answers the last message of the user, with the whole conversation as its
//! history, calling its tools as long as it needs them. The history of a conversation is read from the database, never
//! from the page; an exchange that is not saved, like the one of the assistant of the diagram, gives its own.

use std::collections::HashMap;
use std::time::Instant;

use genai::Client;
use genai::chat::{
    ChatMessage, ChatOptions, ChatRequest, ChatRole, ChatStreamEvent, ContentPart, MessageContent, StreamEnd, ToolCall,
    ToolResponse,
};
use laravel::db::Json;
use laravel::model::{create, update};
use laravel::stream::StreamExt;

use crate::ai::answers::{Answer, Running};
use crate::ai::failure;
use crate::ai::target::Effort;
use crate::ai::tools::Toolbox;
use crate::ai::ui_stream::UiStream;
use crate::ai::usage::Run;
use crate::models::{
    AiFeature, Conversation, ConversationMessage, MessagePart, MessageStatus, Provider, Role, TokenUsage, ToolPart,
    ToolState,
};

/// The agent that answers: the model, what it is told and the tools it calls.
pub struct Agent {
    pub provider: Provider,
    pub model: String,
    pub effort: Effort,
    pub instructions: String,
    pub toolbox: Toolbox,
    /// The calls to the model the answer may take, as the user chose in their settings.
    pub max_steps: usize,
    /// Where the agent answers, for the usage settings.
    pub feature: AiFeature,
}

/// A turn of a saved conversation.
pub struct Turn {
    pub conversation: Conversation,
    pub agent: Agent,
}

/// An answer that paused for the approval of some of its calls, as it was kept.
#[derive(Clone, Debug)]
pub struct PausedAnswer {
    pub parts: Vec<MessagePart>,
    /// The provider that wrote it, which alone reads its replay again.
    pub provider: Option<String>,
    pub usage: Option<TokenUsage>,
    /// The messages of the answer as its provider wrote them.
    pub replay: Option<Vec<ChatMessage>>,
}

impl PausedAnswer {
    /// The calls of the answer waiting for the user to approve them.
    pub fn waiting_calls(&self) -> impl Iterator<Item = &ToolPart> {
        self.parts.iter().filter_map(|part| match part {
            MessagePart::Tool(tool) if tool.state == ToolState::ApprovalRequested => Some(tool),
            _ => None,
        })
    }
}

/// An answer that ended, as it is kept.
pub struct Ended {
    pub status: MessageStatus,
    pub parts: Vec<MessagePart>,
    pub provider: String,
    pub model: String,
    pub usage: Option<TokenUsage>,
    /// The messages of an answer that paused, as its provider wrote them.
    pub replay: Option<Vec<ChatMessage>>,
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
    /// Stream the answer of the agent to the conversation, the whole conversation as its history, and save it.
    pub async fn answer(self, running: Running, mut stream: UiStream, start: Start) -> laravel::Result<()> {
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
        let resume = paused.as_ref().map(|message| PausedAnswer {
            parts: message.parts.0.clone(),
            provider: message.provider.clone(),
            usage: message.usage.as_ref().map(|usage| usage.0.clone()),
            replay: message.replay.as_ref().map(|replay| replay.0.clone()),
        });
        let history = history(earlier.iter().map(|message| (message.role, message.parts.as_slice())));
        let ended = self
            .agent
            .answer(
                history,
                &running.answer,
                &mut stream,
                resume.map(|paused| (paused, decisions)),
            )
            .await?;

        let Some(ended) = ended else {
            return Ok(());
        };

        let parts = Json(ended.parts);
        let status = ended.status;
        let replay = ended.replay.map(Json);
        let usage = ended.usage.map(Json);

        match paused {
            Some(mut message) => {
                update!(message {
                    parts,
                    status,
                    provider: Some(ended.provider),
                    model: Some(ended.model),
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
                    provider: Some(ended.provider),
                    model: Some(ended.model),
                    usage,
                    replay,
                })
                .await?;
            }
        }

        Ok(())
    }
}

impl Agent {
    /// Stream the answer of the agent after the history, the model being called again with the answers of the tools
    /// it called, until it writes its final text, takes all its steps, or calls a tool the user must approve first: the
    /// answer then pauses, and goes on once the user decides, from the paused answer and what they decided for each of
    /// its calls, by id. An answer the user stops keeps what was written until then, and ends as cancelled; an answer
    /// the page stops reading goes on until its end. An answer the provider fails to finish gives nothing to keep, the
    /// user asking it again, unless a tool already ran: what it changed stays known.
    ///
    /// # Errors
    ///
    /// When no client of the providers can be made.
    pub async fn answer(
        mut self,
        history: Vec<ChatMessage>,
        answer: &Answer,
        stream: &mut UiStream,
        resume: Option<(PausedAnswer, HashMap<String, bool>)>,
    ) -> laravel::Result<Option<Ended>> {
        let mut request = ChatRequest::from_messages(history)
            .with_system(&self.instructions)
            .with_tools(self.toolbox.definitions());
        let options = self
            .effort
            .chat_options(self.provider.lab(), &self.model)
            .with_capture_content(true)
            .with_capture_tool_calls(true)
            .with_capture_reasoning_content(true);
        let client = Client::new()?;
        let run = Run::new(&self.provider.id, &self.model, self.feature);
        let mut usage = TokenUsage::default();
        let mut replay: Vec<ChatMessage> = Vec::new();
        let mut steps = 0;
        let resumed = resume.is_some();

        stream.start();

        if let Some((paused, decisions)) = resume {
            replay = self.paused_replay(&paused);
            steps = replay
                .iter()
                .filter(|message| message.role == ChatRole::Assistant)
                .count();
            usage = paused.usage.clone().unwrap_or_default();

            for message in &replay {
                request = request.append_message(message.clone());
            }

            stream.continue_from(paused.parts.clone());

            for response in self.run_decided(&paused, &decisions, answer, stream).await {
                let response = ChatMessage::from(response);

                request = request.append_message(response.clone());
                replay.push(response);
            }
        }

        let outcome = loop {
            if answer.is_cancelled() {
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
                .step(&client, &request, &options, (answer, &run), stream, &mut usage)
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
                    () = answer.cancelled() => {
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

            if answer.is_cancelled() {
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

                if !resumed && !stream.has_run_tools() {
                    return Ok(None);
                }

                MessageStatus::Completed
            }
        };

        let has_usage = usage.input_tokens.is_some() || usage.output_tokens.is_some();

        Ok(Some(Ended {
            status,
            parts: stream.take_parts(),
            provider: self.provider.id,
            model: self.model,
            usage: has_usage.then_some(usage),
            replay: (status == MessageStatus::Paused).then_some(replay),
        }))
    }

    /// What the paused answer said until it paused, without the answers of the calls waiting for the user: as its
    /// provider wrote it when it goes on with the same provider, rebuilt from its parts otherwise, since another
    /// provider cannot read what the first one returned.
    fn paused_replay(&self, paused: &PausedAnswer) -> Vec<ChatMessage> {
        if let Some(replay) = &paused.replay
            && paused.provider.as_deref() == Some(self.provider.id.as_str())
        {
            return replay.clone();
        }

        let waiting: Vec<&str> = paused.waiting_calls().map(|tool| tool.tool_call_id.as_str()).collect();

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
        paused: &PausedAnswer,
        decisions: &HashMap<String, bool>,
        answer: &Answer,
        stream: &mut UiStream,
    ) -> Vec<ToolResponse> {
        let waiting: Vec<&ToolPart> = paused.waiting_calls().collect();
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
                () = answer.cancelled() => {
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

    /// One call to the model, streamed to the page, and recorded once it ends.
    async fn step(
        &self,
        client: &Client,
        request: &ChatRequest,
        options: &ChatOptions,
        (answer, run): (&Answer, &Run),
        stream: &mut UiStream,
        usage: &mut TokenUsage,
    ) -> StepOutcome {
        let target = self.provider.service_target(&self.model);
        let started = Instant::now();

        let response = tokio::select! {
            response = client.exec_chat_stream(target, request.clone(), Some(options)) => response,
            () = answer.cancelled() => return StepOutcome::Cancelled,
        };

        let mut events = match response {
            Ok(response) => response.stream,
            Err(error) => {
                run.failed(started).await;

                return StepOutcome::Failed(error);
            }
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
                Some(Ok(ChatStreamEvent::End(end))) => {
                    run.answered(started, end.captured_usage.as_ref()).await;

                    return ended(end, usage);
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    run.failed(started).await;

                    return StepOutcome::Failed(error);
                }
                None => {
                    run.answered(started, None).await;

                    return StepOutcome::Answered;
                }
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
pub fn history<'a>(messages: impl IntoIterator<Item = (Role, &'a [MessagePart])>) -> Vec<ChatMessage> {
    let mut entries: Vec<Entry> = Vec::new();

    for (role, parts) in messages {
        match role {
            Role::User => {
                let text = parts
                    .iter()
                    .filter_map(|part| match part {
                        MessagePart::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");

                if text.trim().is_empty() {
                    continue;
                }

                let files: Vec<ContentPart> = parts.iter().filter_map(file_content).collect();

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
                for entry in assistant_entries(parts) {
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

/// A file joined to a message, as the provider receives it: a text file in the text of the message, any other in its
/// bytes, which a provider that cannot read its type skips or refuses.
fn file_content(part: &MessagePart) -> Option<ContentPart> {
    let MessagePart::File {
        media_type, filename, ..
    } = part
    else {
        return None;
    };

    if let Some(text) = part.text_content() {
        let name = filename.as_deref().unwrap_or("file").replace('"', "'");
        let media_type = media_type.replace('"', "'");

        return Some(ContentPart::from_text(format!(
            "<file name=\"{name}\" type=\"{media_type}\">\n{text}\n</file>"
        )));
    }

    Some(ContentPart::from_binary_base64(
        media_type.clone(),
        part.base64_content()?,
        filename.clone(),
    ))
}
