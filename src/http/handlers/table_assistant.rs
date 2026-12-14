//! The AI helpers of the Tables tab: the profile of the columns, the filters written from a sentence, the reading of a
//! table, the indexes of a view, and a quick question about the table. They never send the data of a table the agent
//! may not read, and never do more than the user.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::Streamed;
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::task;
use laravel::validation::invalid;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::ai::answers::Answers;
use crate::ai::artifacts::ArtifactError;
use crate::ai::artifacts::profile::profile as profile_table;
use crate::ai::assistant::AssistantError;
use crate::ai::instructions::AccessMode;
use crate::ai::target::Effort;
use crate::ai::tools::{AgentTool, Toolbox};
use crate::ai::turn::{self, Agent};
use crate::ai::ui_stream::UiStream;
use crate::http::handlers::conversations::{UiMessageInput, selected_provider, text_of};
use crate::http::handlers::erd_assistant::{parts_of, role};
use crate::http::handlers::table_design::project_config;
use crate::http::handlers::tables::{TableName, respond};
use crate::models::{AiFeature, DriverConfig, Project, User};
use crate::privileges::{Privilege, TableAccess};
use crate::query_plan::{self, PlanRequest};
use crate::ssh::Tunnels;
use crate::tables::assistant::{self, Asked, PlannedView};
use crate::tables::structure::{self, TableStructure};
use crate::tables::view::{Match, TableView};
use crate::tables::{Browser, Schemas, TableError, query, rows};

/// The rows a query of the quick chat gives the model at most.
const CHAT_MAX_ROWS: usize = 100;

/// The requests to the model an answer of the quick chat makes at most.
const CHAT_MAX_STEPS: usize = 8;

/// The most messages an exchange of the quick chat sends back.
const MAX_MESSAGES: usize = 40;

/// The model chosen by the user for a helper, and the language of their page.
#[laravel::input]
#[validate(authenticated)]
pub struct HelperInput {
    #[validate(required.message("validation.required"))]
    pub provider: String,
    #[validate(required.message("validation.required"))]
    pub model: String,
    pub locale: Option<String>,
}

#[laravel::input]
#[validate(authenticated)]
pub struct FilterInput {
    #[validate(required.message("validation.required"))]
    pub provider: String,
    #[validate(required.message("validation.required"))]
    pub model: String,
    pub locale: Option<String>,
    #[validate(
        required.message("validation.required"),
        max_length(500).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub prompt: String,
}

/// A question of the quick chat, with the messages exchanged so far: the exchange is not saved.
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

/// The table a helper reads, opened as the user reaches it.
struct OpenedTable {
    config: DriverConfig,
    browser: Browser,
    /// The structure of the table, without the tables the agent may not read.
    structure: TableStructure,
    /// The tables the agent may not read: disabled in the settings of the project, or out of the user's reach.
    hidden: Vec<String>,
}

/// Open the table for a helper of the agent: refused when the settings of the project keep it from the agent, or the
/// user may not read it.
async fn open(
    project: &Project,
    user: &User,
    table: &str,
    tunnels: &Tunnels,
    schemas: &Schemas,
) -> laravel::Result<OpenedTable> {
    let config = project_config(project).await?;
    let disabled = config.disabled_tables.as_deref().cloned().unwrap_or_default();

    if disabled.iter().any(|name| name == table) {
        return Err(laravel::abort_with(
            403,
            json!({ "key": "tables.workspace.agent_disabled" }).to_string(),
        ));
    }

    let access = TableAccess::of(user, &project.key()).await?;
    let browser = Browser::open_as(&config, access, tunnels, schemas, false)
        .await
        .map_err(failure)?;
    let opened = browser
        .require(Privilege::Select, Some(table))
        .and_then(|()| browser.table(table).cloned());
    let schema = match opened {
        Ok(schema) => schema,
        Err(error) => {
            browser.close().await;

            return Err(failure(error));
        }
    };
    let mut hidden = disabled;

    hidden.extend(browser.out_of_reach().iter().cloned());

    let mut visible = (*browser.visible_schema()).clone();

    visible.tables.retain(|other| !hidden.contains(&other.name));

    let mut structure = structure::structure(&visible, &schema);

    structure
        .foreign_keys
        .retain(|key| !hidden.contains(&key.references_table));

    for column in &mut structure.columns {
        if column
            .references
            .as_ref()
            .is_some_and(|reference| hidden.contains(&reference.table))
        {
            column.references = None;
        }
    }

    Ok(OpenedTable {
        config,
        browser,
        structure,
        hidden,
    })
}

/// The error of the database as the page shows it.
fn failure(error: TableError) -> laravel::Error {
    match respond::<()>(Err(error)) {
        Err(error) => error,
        Ok(_) => laravel::abort(500),
    }
}

/// The profile of the columns, computed by the database alone: it is shown before the agent explains it.
pub async fn profile(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let OpenedTable { mut browser, .. } = open(&project, &user, &name.table, &tunnels, &schemas).await?;
    let profiled = profile_of(&mut browser, &name.table).await;

    browser.close().await;

    match profiled {
        Ok(profile) => Ok(Json(json!({ "data": profile }))),
        Err(error @ ArtifactError::TableNotFound(_)) => Err(laravel::abort_with(404, error.for_page())),
        Err(error) => invalid!(query => error.for_page()),
    }
}

async fn profile_of(browser: &mut Browser, table: &str) -> Result<Value, ArtifactError> {
    let table = browser.table(table)?.clone();
    let profile = profile_table(&mut browser.database, &table).await?;

    Ok(serde_json::to_value(profile).unwrap_or_default())
}

/// The filters of the grid matching a sentence of the user, checked against the table.
pub async fn filter(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<FilterInput>,
) -> laravel::Result<Json<Value>> {
    let provider = selected_provider(&input.provider, &input.model).await?;
    let opened = open(&project, &user, &name.table, &tunnels, &schemas).await?;
    let family = opened.browser.database.family();
    let table = opened.browser.table(&name.table).map_err(failure)?.clone();

    opened.browser.close().await;

    let asked = Asked {
        provider: &provider,
        model: &input.model,
        locale: input.locale.as_deref(),
    };
    let suggestion = assistant::suggest_filter(
        &asked,
        family,
        &table,
        &opened.structure,
        &input.prompt,
        &mut no_tools(&tunnels, &schemas),
    )
    .await;

    answered(suggestion)
}

/// What the table holds and what looks wrong in its data, from its structure and the profile of its columns.
pub async fn insights(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<HelperInput>,
) -> laravel::Result<Json<Value>> {
    let provider = selected_provider(&input.provider, &input.model).await?;
    let OpenedTable {
        mut browser, structure, ..
    } = open(&project, &user, &name.table, &tunnels, &schemas).await?;
    let profiled = profile_of(&mut browser, &name.table).await;

    browser.close().await;

    let profile = match profiled {
        Ok(profile) => profile,
        Err(error) => invalid!(query => error.for_page()),
    };
    let asked = Asked {
        provider: &provider,
        model: &input.model,
        locale: input.locale.as_deref(),
    };

    answered(assistant::explain(&asked, &structure, &profile, &mut no_tools(&tunnels, &schemas)).await)
}

/// The indexes that would speed up the view, from the plan of its statement, with the alerts of that plan. The view
/// comes in the address, as the grid reads its rows.
#[allow(clippy::too_many_arguments)]
pub async fn indexes(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    Query(view): Query<TableView>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<HelperInput>,
) -> laravel::Result<Json<Value>> {
    let view = view.checked()?;
    let provider = selected_provider(&input.provider, &input.model).await?;
    let OpenedTable {
        config,
        mut browser,
        hidden,
        ..
    } = open(&project, &user, &name.table, &tunnels, &schemas).await?;
    let planned = plan_of(&project, &mut browser, &name.table, &view, &hidden).await;

    browser.close().await;

    let (statement, estimated_rows, plan) = match planned {
        Ok(planned) => planned,
        Err(error) => return Err(failure(error)),
    };
    let asked = Asked {
        provider: &provider,
        model: &input.model,
        locale: input.locale.as_deref(),
    };
    let view = PlannedView {
        driver: config.driver_id,
        table: &name.table,
        query: &statement,
        estimated_rows,
        plan: &plan,
    };

    answered(assistant::suggest_indexes(&asked, &view, &mut no_tools(&tunnels, &schemas)).await)
}

/// The statement of the view, the rows of the table and the summary of the plan of the statement.
async fn plan_of(
    project: &Project,
    browser: &mut Browser,
    table: &str,
    view: &TableView,
    hidden: &[String],
) -> Result<(String, i64, Value), TableError> {
    let schema = browser.table(table)?.clone();
    let statement = query::all(browser.database.family(), &schema, view)?.readable;
    let whole_table = TableView {
        filters: Vec::new(),
        r#match: Match::All,
        sorts: Vec::new(),
        page: 1,
        per_page: 1,
    };
    let estimated_rows = rows::count(browser, table, &whole_table).await?.total;
    let database_schema = Arc::clone(&browser.schema);
    let plan = query_plan::explain(
        &mut browser.database,
        &database_schema,
        PlanRequest {
            project_id: project.id,
            conversation_id: None,
            sql: &statement,
            bindings: None,
            hidden_tables: hidden,
        },
    )
    .await
    .map_err(|error| TableError::Query(error.message))?;

    Ok((statement, estimated_rows, query_plan::summarize(&plan)))
}

/// A quick question about the table, answered in a stream without being saved as a conversation. The agent knows the
/// structure of the table and the statement of the rows the user looks at, given in the address, and only reads.
#[allow(clippy::too_many_arguments)]
pub async fn chat(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(name): Params<TableName>,
    Query(view): Query<TableView>,
    answers: Inject<Answers>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<ChatInput>,
) -> laravel::Result<Response> {
    if input.messages.len() > MAX_MESSAGES {
        invalid!(messages => json!({ "key": "validation.max.array", "params": { "max": MAX_MESSAGES } }).to_string());
    }

    let last = input.messages.last().filter(|message| message.role == "user");

    if last.is_none_or(|message| text_of(&message.parts).trim().is_empty()) {
        invalid!(messages => "validation.required");
    }

    let view = view.checked()?;
    let provider = selected_provider(&input.provider, &input.model).await?;
    let OpenedTable {
        config,
        browser,
        structure,
        ..
    } = open(&project, &user, &name.table, &tunnels, &schemas).await?;
    let statement = browser
        .table(&name.table)
        .and_then(|table| query::all(browser.database.family(), table, &view));

    browser.close().await;

    let statement = statement.map_err(failure)?.readable;
    let access = TableAccess::of(&user, &project.key()).await?;
    let agent = Agent {
        instructions: assistant::chat_instructions(config.driver_id, &structure, &statement, input.locale.as_deref()),
        toolbox: Toolbox::new(AccessMode::ReadOnly, Some(config), tunnels.into(), schemas.into())
            .only(&[
                AgentTool::ReadQuery,
                AgentTool::ProfileTable,
                AgentTool::FocusTable,
                AgentTool::DatabaseSchema,
            ])
            .with_access(access)
            .with_max_rows(CHAT_MAX_ROWS),
        provider,
        model: input.model,
        effort: Effort::Default,
        max_steps: CHAT_MAX_STEPS,
        feature: AiFeature::TableChat,
    };
    let history = turn::history(
        input
            .messages
            .iter()
            .filter_map(|message| Some((role(&message.role)?, parts_of(&message.parts))))
            .collect::<Vec<_>>()
            .iter()
            .map(|(role, parts)| (*role, parts.as_slice())),
    );
    let answers: Arc<Answers> = answers.into();
    // One answer at a time for the user on the table: a new question stops the one still written.
    let running = answers
        .start(exchange_id(user.id, &project.key(), &name.table), project.id, user.id)
        .await;
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let answer = Arc::clone(&running.answer);

    task::background(async move {
        let mut stream = UiStream::new(sender);

        agent.answer(history, &running.answer, &mut stream, None).await?;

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

/// The tools of a helper that reads nothing itself: what it needs is in its prompt.
fn no_tools(tunnels: &Inject<Tunnels>, schemas: &Inject<Schemas>) -> Toolbox {
    Toolbox::new(
        AccessMode::ReadOnly,
        None,
        tunnels.clone().into(),
        schemas.clone().into(),
    )
    .only(&[])
}

/// The answer of the agent, or the reason the provider gave none.
fn answered<T: serde::Serialize>(result: Result<T, AssistantError>) -> laravel::Result<Json<Value>> {
    match result {
        Ok(data) => Ok(Json(json!({ "data": data }))),
        Err(error) => invalid!(ai => error.0.to_string()),
    }
}

/// The exchange of the user about a table of the project, whose answers follow one another.
fn exchange_id(user_id: u64, project: &str, table: &str) -> Uuid {
    let mut first = DefaultHasher::new();
    let mut second = DefaultHasher::new();

    ("table-chat", user_id, project, table).hash(&mut first);
    (table, project, user_id, "table-chat").hash(&mut second);

    Uuid::from_u64_pair(first.finish(), second.finish())
}
