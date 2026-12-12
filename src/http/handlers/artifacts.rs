//! The data of the artifacts the agent displays in the chat, read again from the arguments it saved with each tool
//! call, on the database of the project and with the tables hidden from the agent still hidden.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::{Download, File, Json};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::validation::invalid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ai::artifacts::{self, ArtifactError, PAGE_SIZES, write_impact};
use crate::ai::tools::AgentTool;
use crate::exports::Destination;
use crate::http::handlers::conversations::owned;
use crate::models::{Conversation, DriverConfig, MessagePart, Project, QueryPlan, ToolState, User};
use crate::ssh::Tunnels;
use crate::tables::Browser;
use crate::tables::Schemas;
use crate::tables::rows::JsonRow;
use crate::tables::view::Direction;

#[derive(Deserialize)]
pub struct ToolCall {
    tool_call: String,
}

/// A page of the rows, sorted on one of their columns, or the first of them as CSV.
#[laravel::query]
pub struct ResultsView {
    #[default = 1]
    #[validate(min_value(1))]
    page: usize,
    #[default = 25]
    #[serde(rename = "perPage")]
    per_page: usize,
    sort: Option<String>,
    #[default]
    direction: Direction,
    format: Option<String>,
}

/// A row of a table related to the one of the call, which the user went to: its table and its key, as JSON.
#[laravel::query]
pub struct RelatedRecord {
    table: Option<String>,
    key: Option<String>,
}

/// The rows of a ShowQueryResults call, a page as JSON or the first ones as CSV.
pub async fn results(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Query(view): Query<ResultsView>,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Response> {
    let arguments = tool_arguments(
        owned(conversation.clone(), &user)?,
        &call.tool_call,
        AgentTool::ShowQueryResults,
    )
    .await?;
    let per_page = if PAGE_SIZES.contains(&view.per_page) {
        view.per_page
    } else {
        25
    };
    let sort = view.sort.as_deref().map(|column| (column, view.direction));

    if view.format.as_deref() == Some("csv") {
        let name = artifacts::csv_file_name(&arguments);
        let csv = read(&conversation, &user, &tunnels, &schemas, async |browser, hidden| {
            artifacts::csv(browser, &arguments, hidden, sort).await
        })
        .await?;

        return match csv {
            Ok(csv) => Ok(Download::new(name, csv).into_response()),
            Err(error) => respond::<()>(Ok(Err(error))).map(IntoResponse::into_response),
        };
    }

    respond(
        read(&conversation, &user, &tunnels, &schemas, async |browser, hidden| {
            artifacts::results(browser, &arguments, hidden, view.page, per_page, sort).await
        })
        .await,
    )
    .map(IntoResponse::into_response)
}

/// The value of each card of a ShowKpis call, or the error preventing it.
pub async fn kpis(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let arguments = tool_arguments(
        owned(conversation.clone(), &user)?,
        &call.tool_call,
        AgentTool::ShowKpis,
    )
    .await?;

    respond(
        read(&conversation, &user, &tunnels, &schemas, async |browser, hidden| {
            Ok(artifacts::kpis(browser, &arguments, hidden).await)
        })
        .await,
    )
}

/// The points of a ShowChart call, the first ones when there are too many.
pub async fn chart(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let arguments = tool_arguments(
        owned(conversation.clone(), &user)?,
        &call.tool_call,
        AgentTool::ShowChart,
    )
    .await?;

    respond(
        read(&conversation, &user, &tunnels, &schemas, async |browser, hidden| {
            artifacts::chart(browser, &arguments, hidden).await
        })
        .await,
    )
}

/// The profile of the table of a ProfileTable call.
pub async fn profile(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let arguments = tool_arguments(
        owned(conversation.clone(), &user)?,
        &call.tool_call,
        AgentTool::ProfileTable,
    )
    .await?;

    respond(
        read(&conversation, &user, &tunnels, &schemas, async |browser, hidden| {
            artifacts::profile(browser, &arguments, hidden).await
        })
        .await,
    )
}

/// The row of a ShowRecord call, or the one of a related table the user went to.
pub async fn record(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Query(related): Query<RelatedRecord>,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let arguments = tool_arguments(
        owned(conversation.clone(), &user)?,
        &call.tool_call,
        AgentTool::ShowRecord,
    )
    .await?;
    let related: Option<(String, JsonRow)> = match (related.table, related.key) {
        (Some(table), Some(key)) => match serde_json::from_str(&key) {
            Ok(key) => Some((table, key)),
            Err(_) => invalid!(key => "validation.json"),
        },
        (None, None) => None,
        (None, Some(_)) => invalid!(table => "validation.required"),
        (Some(_), None) => invalid!(key => "validation.required"),
    };

    respond(
        read(&conversation, &user, &tunnels, &schemas, async |browser, hidden| {
            let related = related.as_ref().map(|(table, key)| (table.as_str(), key));

            artifacts::record(browser, &arguments, hidden, related).await
        })
        .await,
    )
}

/// The plan stored by an ExplainQuery call, as it was when the agent asked for it: it is never computed again, so that a
/// plan made before an index was created still shows the plan of before.
pub async fn explain(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<Json<Value>> {
    let conversation = owned(conversation, &user)?;
    let output = tool_output(&conversation, &call.tool_call, AgentTool::ExplainQuery).await?;
    let plan_id = serde_json::from_str::<Value>(&output)
        .ok()
        .and_then(|output| output["planId"].as_str()?.parse::<Ulid>().ok())
        .ok_or_else(|| laravel::abort(404))?;
    let plan = QueryPlan::of_conversation(conversation.id, plan_id)
        .await?
        .ok_or_else(|| laravel::abort(404))?;

    Ok(Json(json!({ "data": plan.normalized() })))
}

/// The archive an ExportDatabase call wrote. Only its name is kept from the path saved with the call: it is looked for
/// in the exports folder of the user in the project, so that no path leads elsewhere.
pub async fn download(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<File> {
    let conversation = owned(conversation, &user)?;
    let output = tool_output(&conversation, &call.tool_call, AgentTool::ExportDatabase).await?;
    let output: Value = serde_json::from_str(&output).unwrap_or_default();
    let project = Project::find_or_fail(conversation.project_id).await?;
    let file = output["path"]
        .as_str()
        .filter(|_| output["success"] == true)
        .and_then(|path| Destination::of(&project.path, user.id).file(path))
        .filter(|file| file.is_file())
        .ok_or_else(|| laravel::abort(404))?;
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();

    Ok(File::download(file).name(name))
}

/// The rows a WriteQuery call waiting for the approval of the user would change, without changing them: none for a
/// query that neither updates nor deletes rows, or whose changes could not all be rolled back.
pub async fn write_preview(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let conversation = owned(conversation, &user)?;
    let arguments = conversation
        .messages()
        .await?
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::Tool(waiting)
                if waiting.tool_call_id == call.tool_call
                    && waiting.tool_name() == AgentTool::WriteQuery.name()
                    && waiting.state == ToolState::ApprovalRequested =>
            {
                Some(waiting.input.clone())
            }
            _ => None,
        })
        .ok_or_else(|| laravel::abort(404))?;

    respond(
        read(&conversation, &user, &tunnels, &schemas, async |browser, hidden| {
            Ok(json!({
                "query": arguments["query"].as_str().unwrap_or_default(),
                "affectedRows": write_impact::affected_rows(browser, &arguments, hidden).await?,
            }))
        })
        .await,
    )
}

/// The arguments the agent gave a call of the tool that answered, in the conversation. A call still running, or one
/// that failed, displays nothing: the page asks again once the answer is saved.
async fn tool_arguments(conversation: Conversation, tool_call_id: &str, tool: AgentTool) -> laravel::Result<Value> {
    conversation
        .messages()
        .await?
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::Tool(call)
                if call.tool_call_id == tool_call_id
                    && call.tool_name() == tool.name()
                    && call.state == ToolState::OutputAvailable =>
            {
                Some(call.input.clone())
            }
            _ => None,
        })
        .ok_or_else(|| laravel::abort(404))
}

/// What a call of the tool that answered gave the agent, in the conversation.
async fn tool_output(conversation: &Conversation, tool_call_id: &str, tool: AgentTool) -> laravel::Result<String> {
    conversation
        .messages()
        .await?
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::Tool(call)
                if call.tool_call_id == tool_call_id
                    && call.tool_name() == tool.name()
                    && call.state == ToolState::OutputAvailable =>
            {
                call.output.clone()
            }
            _ => None,
        })
        .ok_or_else(|| laravel::abort(404))
}

/// Read the artifact on the database of the project of the conversation, as the user reaches it, then close the
/// connection.
async fn read<T>(
    conversation: &Conversation,
    user: &User,
    tunnels: &Tunnels,
    schemas: &Schemas,
    read: impl AsyncFnOnce(&mut Browser, &[String]) -> Result<T, ArtifactError>,
) -> laravel::Result<Result<T, ArtifactError>> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(conversation.project_id))
        .first_or_fail()
        .await?;
    let hidden_tables = config
        .disabled_tables
        .as_deref()
        .map_or_else(Vec::new, |tables| tables.to_vec());

    Ok(match Browser::open_for(&config, user, tunnels, schemas, false).await {
        Ok(mut browser) => {
            let result = read(&mut browser, &hidden_tables).await;

            browser.close().await;

            result
        }
        Err(error) => Err(error.into()),
    })
}

/// The data, or the error explaining why it can't be read, shaped as a validation error so that the page shows it.
fn respond<T: Serialize>(result: laravel::Result<Result<T, ArtifactError>>) -> laravel::Result<Json<Value>> {
    match result? {
        Ok(data) => Ok(Json(json!({ "data": data }))),
        Err(error @ ArtifactError::TableNotFound(_)) => Err(laravel::abort_with(404, error.for_page())),
        Err(error) => invalid!(query => error.for_page()),
    }
}
