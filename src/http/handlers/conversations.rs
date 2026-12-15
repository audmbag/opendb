//! The conversations of the user with the agent of a project: starting one, reading it, and the answers of the agent,
//! streamed to the chat of the page.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::db::Json as JsonColumn;
use laravel::http::{Download, Json, NoContent, Streamed};
use laravel::inertia::{self, Page, props};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::task;
use laravel::validation::invalid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::ai::answers::Answers;
use crate::ai::instructions::AccessMode;
use crate::ai::settings::AgentSettings;
use crate::ai::target::Effort;
use crate::ai::tools::Toolbox;
use crate::ai::turn::{Agent, Start, Turn};
use crate::ai::ui_stream::UiStream;
use crate::ai::{instructions, title};
use crate::exports::settings::ExportSettings;
use crate::http::handlers::project_home::project_page;
use crate::models::{
    AiFeature, Conversation, ConversationMessage, DriverConfig, MemoryEntry, MessagePart, MessageStatus, Project,
    ProjectPolicy, ProjectStatus, Provider, Role, ToolState, User,
};
use crate::privileges::TableAccess;
use crate::ssh::Tunnels;
use crate::tables::Schemas;

/// The conversations of the user in the project, the last started first.
pub async fn index(project: Project, Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    let conversations = Conversation::query()
        .filter(Conversation::user_id.eq(user.id))
        .filter(Conversation::project_id.eq(project.id))
        .filter(Conversation::is_archived.eq(false))
        .latest(Conversation::created_at)
        .get()
        .await?;

    Ok(Json(json!({ "data": conversations })))
}

/// The model the user chose: the application has no default one, so every request running a model names it.
#[laravel::input]
#[validate(authenticated)]
pub struct StartInput {
    #[validate(required.message("validation.required"))]
    pub message: String,
    #[validate(required.message("validation.required"))]
    pub provider: String,
    #[validate(required.message("validation.required"))]
    pub model: String,
}

/// Start a conversation without a title: the model writes it in the background, so the conversation opens at once.
pub async fn store(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<StartInput>,
) -> laravel::Result<Json<Value>> {
    let provider = selected_provider(&input.provider, &input.model).await?;

    if project.status == ProjectStatus::Draft {
        return Err(laravel::abort(404));
    }

    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
    })
    .await?;

    task::background(title::generate(
        conversation.clone(),
        input.message,
        provider,
        input.model,
    ))?;

    Ok(Json(json!({ "conversation": conversation })))
}

/// The provider holding the model, which must still be offered in the chat: a model the user has since turned off,
/// or a provider disconnected, is refused.
pub(crate) async fn selected_provider(provider: &str, model: &str) -> laravel::Result<Provider> {
    let provider = Provider::find(provider.to_string())
        .await?
        .filter(Provider::is_connected);

    match provider {
        Some(provider)
            if provider
                .listed_models()
                .iter()
                .any(|known| known.id == model && known.active) =>
        {
            Ok(provider)
        }
        Some(_) => invalid!(model => "validation.exists"),
        None => invalid!(provider => "validation.exists"),
    }
}

/// A conversation of the user: nobody else reads it, whoever reaches its project.
pub(crate) fn owned(conversation: Conversation, user: &User) -> laravel::Result<Conversation> {
    if conversation.belongs_to(user) && !conversation.is_archived {
        Ok(conversation)
    } else {
        Err(laravel::abort(404))
    }
}

/// The page of a conversation, with its messages as the chat reads them.
pub async fn page(
    project: Project,
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<Page> {
    let conversation = owned(conversation, &user)?;

    if conversation.project_id != project.id {
        return Err(laravel::abort(404));
    }

    let (project, _) = project_page(project, &user).await?;
    let messages: Vec<Value> = conversation.messages().await?.iter().map(ui_message).collect();

    Ok(inertia::render(
        "projects/conversation/conversation",
        props! {
            "project" => project,
            "conversation" => conversation,
            "initialMessages" => messages,
        },
    ))
}

/// A message as the chat of the page reads it, an answer followed by the provider and the model that wrote it, and by
/// whether the user stopped it.
///
/// A joined file is given by its address, not by its bytes, which would weigh on every visit of the page.
fn ui_message(message: &ConversationMessage) -> Value {
    let mut parts: Vec<Value> = message
        .parts
        .iter()
        .enumerate()
        .map(|(index, part)| match part {
            MessagePart::File { .. } => {
                let mut part = json!(part);

                part["url"] = json!(file_url(message, index));
                part
            }
            part => json!(part),
        })
        .collect();

    if message.role == Role::Assistant
        && let (Some(provider), Some(model)) = (&message.provider, &message.model)
    {
        // The ids of the stream, so that an answer resumed after an approval replaces them instead of adding its own.
        parts.push(json!({ "type": "data-provider", "id": "provider", "data": provider }));
        parts.push(json!({ "type": "data-model", "id": "model", "data": model }));

        if message.status == MessageStatus::Cancelled {
            parts.push(json!({ "type": "data-cancelled", "id": format!("cancelled-{}", message.id), "data": true }));
        }
    }

    json!({
        "id": message.id.to_string(),
        "role": message.role,
        "parts": parts,
    })
}

/// The address of a file joined to a message, `index` being its place among the parts of the message.
fn file_url(message: &ConversationMessage, index: usize) -> String {
    format!("{FILES_PREFIX}{}/files/{}/{index}", message.conversation_id, message.id)
}

/// What the address of a joined file starts with: the page sends it back with the message, and only `data:` URLs are
/// new files.
const FILES_PREFIX: &str = "/conversations/";

#[derive(Deserialize)]
pub struct JoinedFile {
    message: u64,
    index: usize,
}

/// A file joined to a message of the conversation, downloaded or shown by the page.
pub async fn file(
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
    Params(joined): Params<JoinedFile>,
) -> laravel::Result<Download> {
    if !conversation.belongs_to(&user) {
        return Err(laravel::abort(404));
    }

    let message = ConversationMessage::query()
        .filter(ConversationMessage::conversation_id.eq(conversation.id))
        .filter(ConversationMessage::id.eq(joined.message))
        .first()
        .await?
        .ok_or_else(|| laravel::abort(404))?;
    let Some(
        part @ MessagePart::File {
            media_type, filename, ..
        },
    ) = message.parts.get(joined.index)
    else {
        return Err(laravel::abort(404));
    };
    let bytes = part.bytes().ok_or_else(|| laravel::abort(404))?;

    Ok(Download::new(filename.clone().unwrap_or_else(|| "file".to_owned()), bytes).content_type(media_type.clone()))
}

/// The conversation, read again by the page while its title is being written.
pub async fn show(
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<Json<Value>> {
    let conversation = owned(conversation, &user)?;

    Ok(Json(json!({ "conversation": conversation })))
}

#[laravel::input(fills = Conversation)]
#[validate(authenticated)]
pub struct RenameInput {
    #[validate(
        required.message("validation.required"),
        min_length(3).message(r#"{"key":"validation.min.string","params":{"min":":min"}}"#),
        max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub title: String,
}

/// Rename the conversation, a title the model is still writing included: the one of the user is kept.
pub async fn update(
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<RenameInput>,
) -> laravel::Result<Json<Value>> {
    let mut conversation = owned(conversation, &user)?;

    update!(conversation { ..input }).await?;

    Ok(Json(json!({ "conversation": conversation })))
}

/// Delete the conversation with its messages, once the answer being written there, if any, is stopped and saved.
pub async fn destroy(
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
    answers: Inject<Answers>,
) -> laravel::Result<NoContent> {
    let conversation = owned(conversation, &user)?;

    answers.stop(conversation.id).await;
    conversation.delete().await?;

    Ok(NoContent)
}

/// A message of the chat of the page: only its role, its text and the files joined to it are read.
#[laravel::input]
pub struct UiMessageInput {
    #[validate(required, one_of("system", "user", "assistant"))]
    pub role: String,
    #[serde(default)]
    pub parts: Vec<Value>,
}

/// The body the chat of the AI SDK sends, with the model the user chose and the language of their interface.
#[laravel::input]
#[validate(authenticated)]
pub struct ChatInput {
    #[validate(required)]
    pub messages: Vec<UiMessageInput>,
    pub trigger: Option<Trigger>,
    #[validate(required.message("validation.required"))]
    pub provider: String,
    #[validate(required.message("validation.required"))]
    pub model: String,
    #[serde(default)]
    pub effort: Effort,
    pub access_mode: Option<AccessMode>,
    pub locale: Option<String>,
}

/// The most files a message may join, and the largest of them, as the prompt of the page allows.
const MAX_ATTACHMENTS: usize = 3;
const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "kebab-case")]
pub enum Trigger {
    SubmitMessage,
    /// The user asks the agent to answer their last message again.
    RegenerateMessage,
}

/// Stream the answer of the agent. An answer asked again replaces the previous one. The answer goes on once the page
/// has stopped reading it, and is saved at its end.
pub async fn chat(
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
    answers: Inject<Answers>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<ChatInput>,
) -> laravel::Result<Streamed> {
    let conversation = owned(conversation, &user)?;
    let provider = selected_provider(&input.provider, &input.model).await?;
    let project = Project::find_or_fail(conversation.project_id).await?;
    let connection = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?;

    let answers: Arc<Answers> = answers.into();

    let prompt = match approval_decisions(&input.messages) {
        Some(decisions) => Prompt::Decided(decisions),
        None => {
            let user_messages: Vec<&UiMessageInput> =
                input.messages.iter().filter(|message| message.role == "user").collect();
            let Some(last_message) = user_messages.last() else {
                invalid!(messages => "validation.required");
            };
            let text = text_of(&last_message.parts);

            if text.trim().is_empty() {
                invalid!(messages => "validation.required");
            }

            let files = files_of(&last_message.parts)?;
            let user_message_count = user_messages.len();

            Prompt::New {
                text,
                files,
                user_message_count,
            }
        }
    };

    // The answer waiting for an approval is read once the previous answer of the conversation is saved: two pages
    // sending the same decisions never run a call twice.
    let running = answers.start(conversation.id, project.id, user.id).await;

    let start = match prompt {
        Prompt::New {
            text,
            files,
            user_message_count,
        } => {
            let regenerated = input.trigger == Some(Trigger::RegenerateMessage)
                && forget_turns_after(&conversation, user_message_count).await?;

            if !regenerated {
                create!(ConversationMessage {
                    conversation_id: conversation.id,
                    role: Role::User,
                    parts: JsonColumn(std::iter::once(MessagePart::Text { text }).chain(files).collect()),
                })
                .await?;
            }

            Start::New
        }
        Prompt::Decided(decisions) => paused_answer(&conversation, decisions).await?,
    };

    let settings = AgentSettings::of(&user);
    // The agent never writes for a user who could not write themselves.
    let access_mode = match input.access_mode.unwrap_or_default() {
        AccessMode::ReadWrite if !user.can(ProjectPolicy::write_with_agent, &project).await? => AccessMode::ReadOnly,
        access_mode => access_mode,
    };
    let access = TableAccess::of(&user, &project.key()).await?;
    let conversation_id = conversation.id;
    let turn = Turn {
        conversation,
        agent: Agent {
            instructions: instructions::for_project(
                &project,
                connection.as_ref(),
                &user,
                access_mode,
                input.locale.as_deref(),
                &MemoryEntry::content(project.id).await?,
            ),
            toolbox: Toolbox::new(access_mode, connection, tunnels.into(), schemas.into())
                .in_conversation(conversation_id)
                .in_project(project.id)
                .with_files(&project.path, user.id)
                .with_export_settings(ExportSettings::of(&user))
                .with_max_rows(settings.max_rows)
                .with_access(access),
            provider,
            model: input.model,
            effort: input.effort,
            max_steps: settings.max_steps,
            feature: AiFeature::Conversation,
        },
    };
    let (sender, mut receiver) = mpsc::unbounded_channel();

    task::background(turn.answer(running, UiStream::new(sender), start))?;

    Ok(Streamed::channel(async move |page| {
        while let Some(chunk) = receiver.recv().await {
            page.send(chunk).await?;
        }

        Ok(())
    })
    .content_type("text/event-stream")
    .with_header("x-vercel-ai-ui-message-stream", "v1")
    .with_header("cache-control", "no-cache"))
}

/// What the user asks the agent: to answer their last message, or to go on with the calls they decided on.
enum Prompt {
    New {
        text: String,
        files: Vec<MessagePart>,
        user_message_count: usize,
    },
    Decided(HashMap<String, bool>),
}

/// What the user decided for the calls waiting for their approval, by id, when the page sends the last answer of the
/// agent back with their decisions rather than a new message.
pub(crate) fn approval_decisions(messages: &[UiMessageInput]) -> Option<HashMap<String, bool>> {
    let last = messages.last().filter(|message| message.role == "assistant")?;
    let decisions: HashMap<String, bool> = last
        .parts
        .iter()
        .filter(|part| {
            matches!(
                part["state"].as_str(),
                Some("approval-responded" | "approval-requested")
            )
        })
        .filter_map(|part| {
            Some((
                part["toolCallId"].as_str()?.to_owned(),
                part["approval"]["approved"].as_bool()?,
            ))
        })
        .collect();

    (!decisions.is_empty()).then_some(decisions)
}

/// The answer of the conversation waiting for the approval of its calls, with what the user decided for each of them.
/// The calls and their arguments are those the server kept, whatever the page sent; the user must decide on all of
/// them. An answer that no longer waits, such as one already resumed, is a conflict.
async fn paused_answer(conversation: &Conversation, decisions: HashMap<String, bool>) -> laravel::Result<Start> {
    let Some(paused) = conversation
        .messages()
        .await?
        .pop()
        .filter(|message| message.role == Role::Assistant && message.status == MessageStatus::Paused)
    else {
        return Err(laravel::abort(409));
    };

    let undecided = paused.parts.iter().any(|part| {
        matches!(part, MessagePart::Tool(tool)
            if tool.state == ToolState::ApprovalRequested && !decisions.contains_key(&tool.tool_call_id))
    });

    if undecided {
        invalid!(messages => "validation.required");
    }

    Ok(Start::Resume {
        paused: Box::new(paused),
        decisions,
    })
}

/// The text of a message of the page, its text parts one after the other.
pub(crate) fn text_of(parts: &[Value]) -> String {
    parts
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The files joined to a message of the page, their bytes in a `data:` URL: at most 3, of 10 MB each.
pub(crate) fn files_of(parts: &[Value]) -> laravel::Result<Vec<MessagePart>> {
    let Ok(files) = parts
        .iter()
        // A file the page sends back by its address is already saved with its message.
        .filter(|part| part["type"] == "file" && !part["url"].as_str().is_some_and(|url| url.starts_with(FILES_PREFIX)))
        .map(|part| {
            let mut part = part.clone();

            // A browser gives no type to a file it does not know, like a CSV on some systems.
            if part["mediaType"].as_str().is_none_or(str::is_empty) {
                part["mediaType"] = json!("application/octet-stream");
            }

            serde_json::from_value::<MessagePart>(part)
        })
        .collect::<Result<Vec<_>, _>>()
    else {
        invalid!(messages => "validation.file");
    };

    if files.len() > MAX_ATTACHMENTS {
        invalid!(messages => json!({ "key": "validation.max.array", "params": { "max": MAX_ATTACHMENTS } }).to_string());
    }

    for file in &files {
        let Some(content) = file.base64_content() else {
            invalid!(messages => "validation.file");
        };

        if content.len() / 4 * 3 > MAX_ATTACHMENT_BYTES {
            invalid!(messages => json!({ "key": "validation.max.file", "params": { "max": MAX_ATTACHMENT_BYTES / 1024 } }).to_string());
        }
    }

    Ok(files)
}

/// Forget everything answered after the given message of the user, so the agent answers it again. False when the
/// message is not saved, like one whose answer failed before the server kept it.
///
/// `user_message_number` is the position of the message among those of the user, from 1.
async fn forget_turns_after(conversation: &Conversation, user_message_number: usize) -> laravel::Result<bool> {
    let messages = conversation.messages().await?;
    let user_message = messages
        .iter()
        .filter(|message| message.role == Role::User)
        .nth(user_message_number.saturating_sub(1));

    let Some(user_message) = user_message else {
        return Ok(false);
    };

    ConversationMessage::query()
        .filter(ConversationMessage::conversation_id.eq(conversation.id))
        .filter(ConversationMessage::id.gt(user_message.id))
        .delete()
        .await?;

    Ok(true)
}

/// Stop the answer being written in the conversation: it keeps what was written until then.
pub async fn cancel(
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
    answers: Inject<Answers>,
) -> laravel::Result<NoContent> {
    let conversation = owned(conversation, &user)?;

    answers.cancel(conversation.id);

    Ok(NoContent)
}
