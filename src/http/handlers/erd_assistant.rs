//! The assistant of the ERD tab, which designs and changes the tables of the diagram. It only sees the tables the agent
//! may read, and runs the changes as the setting of the user says: once they apply its draft, or at once. Its exchange
//! is not saved: the page sends its history with each message.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::http::Streamed;
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::task;
use laravel::validation::invalid;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::ai::answers::Answers;
use crate::ai::instructions::AccessMode;
use crate::ai::settings::AgentSettings;
use crate::ai::target::Effort;
use crate::ai::tools::Toolbox;
use crate::ai::turn::{self, Agent, PausedAnswer};
use crate::ai::ui_stream::UiStream;
use crate::erd::assistant::paused::PausedAnswers;
use crate::erd::assistant::planner::Planner;
use crate::erd::assistant::{self, MAX_CHANGES};
use crate::http::handlers::conversations::{UiMessageInput, approval_decisions, files_of, selected_provider, text_of};
use crate::http::handlers::table_design::{Services, on_database, project_config};
use crate::http::handlers::tables::respond;
use crate::models::{AiFeature, MessagePart, MessageStatus, Project, Role, User};
use crate::privileges::TableAccess;
use crate::ssh::Tunnels;
use crate::tables::{Browser, Schemas};

/// The most messages an exchange sends back.
const MAX_MESSAGES: usize = 60;

/// A message to the assistant, sent by the chat of its panel with the messages exchanged so far, and the provider and
/// the model chosen by the user.
#[laravel::input]
#[validate(authenticated)]
pub struct ChatInput {
    #[validate(required)]
    pub messages: Vec<UiMessageInput>,
    #[validate(required.message("validation.required"))]
    pub provider: String,
    #[validate(required.message("validation.required"))]
    pub model: String,
    pub locale: Option<String>,
}

/// What the user asks the assistant: to answer their last message, or to go on with the changes they decided on.
enum Prompt {
    New,
    Decided {
        paused: Box<PausedAnswer>,
        decisions: HashMap<String, bool>,
    },
}

/// Stream the answer of the assistant. An answer that pauses for the approval of changes is kept here until the user
/// decides; an answer the page stops reading stops too, since nothing keeps it.
#[allow(clippy::too_many_arguments)]
pub async fn chat(
    project: Project,
    Authenticated(user): Authenticated<User>,
    answers: Inject<Answers>,
    paused_answers: Inject<PausedAnswers>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    Valid(input): Valid<ChatInput>,
) -> laravel::Result<Response> {
    if input.messages.len() > MAX_MESSAGES {
        invalid!(messages => json!({ "key": "validation.max.array", "params": { "max": MAX_MESSAGES } }).to_string());
    }

    for message in input.messages.iter().filter(|message| message.role == "user") {
        files_of(&message.parts)?;
    }

    let provider = selected_provider(&input.provider, &input.model).await?;
    let config = project_config(&project).await?;
    let scope = format!("{}:{}", user.id, project.id);
    let decisions = approval_decisions(&input.messages);

    if decisions.is_none() {
        let last = input.messages.last().filter(|message| message.role == "user");

        if last.is_none_or(|message| text_of(&message.parts).trim().is_empty()) {
            invalid!(messages => "validation.required");
        }
    }

    let answers: Arc<Answers> = answers.into();
    // One answer at a time for the user in the project: a decision is read once the answer that paused is kept.
    let running = answers.start(exchange_id(&scope), project.id, user.id).await;
    let (prompt, history) = match decisions {
        Some(decisions) => {
            let Some(paused) = paused_answers.take(&scope, decisions.keys().map(String::as_str)) else {
                return Err(laravel::abort(409));
            };

            if paused
                .waiting_calls()
                .any(|call| !decisions.contains_key(&call.tool_call_id))
            {
                invalid!(messages => "validation.required");
            }

            let earlier = &input.messages[..input.messages.len() - 1];

            (
                Prompt::Decided {
                    paused: Box::new(paused),
                    decisions,
                },
                earlier,
            )
        }
        None => (Prompt::New, input.messages.as_slice()),
    };

    let settings = AgentSettings::of(&user);
    let access = TableAccess::of(&user, &project.key()).await?;
    let disabled = config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);
    let tables: Vec<String> = match Browser::open_as(&config, access.clone(), &tunnels, &schemas, false).await {
        Ok(browser) => {
            let tables = browser
                .visible_tables()
                .map(|table| table.name.clone())
                .filter(|name| !disabled.contains(name))
                .collect();

            browser.close().await;

            tables
        }
        Err(error) => return respond::<()>(Err(error)).map(IntoResponse::into_response),
    };
    let agent = Agent {
        instructions: assistant::instructions(
            config.driver_id,
            &tables,
            settings.schema_apply_mode,
            config.read_only,
            input.locale.as_deref(),
        ),
        toolbox: Toolbox::new(AccessMode::ReadOnly, Some(config), tunnels.into(), schemas.into())
            .with_access(access)
            .with_max_rows(settings.max_rows)
            .for_schema_designer(settings.schema_apply_mode, database.into()),
        provider,
        model: input.model,
        effort: Effort::Default,
        max_steps: settings.max_steps,
        feature: AiFeature::SchemaDesign,
    };
    let history = turn::history(
        history
            .iter()
            .filter_map(|message| Some((role(&message.role)?, parts_of(&message.parts))))
            .collect::<Vec<_>>()
            .iter()
            .map(|(role, parts)| (*role, parts.as_slice())),
    );
    let resume = match prompt {
        Prompt::New => None,
        Prompt::Decided { paused, decisions } => Some((*paused, decisions)),
    };
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let answer = Arc::clone(&running.answer);
    let paused_answers: Arc<PausedAnswers> = paused_answers.into();

    task::background(async move {
        let mut stream = UiStream::new(sender);
        let ended = agent.answer(history, &running.answer, &mut stream, resume).await?;

        if let Some(ended) = ended.filter(|ended| ended.status == MessageStatus::Paused) {
            paused_answers.remember(
                &scope,
                PausedAnswer {
                    parts: ended.parts,
                    provider: Some(ended.provider),
                    usage: ended.usage,
                    replay: ended.replay,
                },
            );
        }

        drop(running);

        Ok(())
    })?;

    Ok(Streamed::channel(async move |page| {
        while let Some(chunk) = receiver.recv().await {
            if page.send(chunk).await.is_err() {
                answer.stop();

                break;
            }
        }

        Ok(())
    })
    .content_type("text/event-stream")
    .with_header("x-vercel-ai-ui-message-stream", "v1")
    .with_header("cache-control", "no-cache")
    .into_response())
}

/// The changes the assistant asks for, read against the database and drawn as a draft before they run.
#[laravel::input]
#[validate(authenticated)]
pub struct PreviewInput {
    #[validate(required)]
    pub changes: Vec<Value>,
}

pub async fn preview(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    database: Inject<DatabaseManager>,
    Valid(input): Valid<PreviewInput>,
) -> laravel::Result<Response> {
    if input.changes.len() > MAX_CHANGES {
        invalid!(changes => json!({ "key": "validation.max.array", "params": { "max": MAX_CHANGES } }).to_string());
    }

    let config = project_config(&project).await?;
    let disabled = config.disabled_tables.as_deref().cloned().unwrap_or_default();
    let services = Services {
        tunnels,
        schemas,
        database,
    };

    on_database(&project, &user, &services, false, async |browser, connection| {
        let mut hidden = disabled;

        hidden.extend(browser.out_of_reach().iter().cloned());

        let planner = Planner {
            browser,
            connection,
            driver: config.driver_id,
            hidden: &hidden,
        };

        Ok(assistant::preview(&planner, &input.changes).await)
    })
    .await
}

/// The exchange of the user in the project, whose answers follow one another.
fn exchange_id(scope: &str) -> Uuid {
    let mut first = DefaultHasher::new();
    let mut second = DefaultHasher::new();

    ("erd-assistant", scope).hash(&mut first);
    (scope, "erd-assistant").hash(&mut second);

    Uuid::from_u64_pair(first.finish(), second.finish())
}

pub(crate) fn role(role: &str) -> Option<Role> {
    match role {
        "user" => Some(Role::User),
        "assistant" => Some(Role::Assistant),
        _ => None,
    }
}

/// The parts of a message of the page the model reads again: its text, its files and its tool calls. The other parts,
/// like the steps of an answer, are left out.
pub(crate) fn parts_of(parts: &[Value]) -> Vec<MessagePart> {
    parts
        .iter()
        .filter_map(|part| serde_json::from_value::<MessagePart>(part.clone()).ok())
        .collect()
}
