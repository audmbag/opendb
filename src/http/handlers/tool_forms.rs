//! The forms the user fills before approving a call of the agent: the row of a CreateRecord call. What they submit is
//! checked, then kept until they approve the call, which writes it.

use laravel::auth::Authenticated;
use laravel::cache;
use laravel::container::Inject;
use laravel::http::Json;
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::ai::tools::create_record::{SUBMISSION_HOURS, Submission, submission_key};
use crate::ai::tools::{AgentTool, guards};
use crate::http::handlers::conversations::owned;
use crate::models::{Conversation, DriverConfig, MessagePart, ToolState, User};
use crate::ssh::Tunnels;
use crate::tables::record_form::{RecordError, RecordForm};
use crate::tables::{Browser, Schemas, TableError};

#[derive(Deserialize)]
pub struct ToolCall {
    tool_call: String,
}

/// The form of the row a CreateRecord call waiting for the approval of the user would write, generated from the
/// columns of its table.
pub async fn record_form(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    let conversation = owned(conversation, &user)?;
    let table = pending_table(&conversation, &call.tool_call).await?;

    with_form(&conversation, &table, &tunnels, &schemas, async |_, form| {
        Ok(Json(json!({ "data": form })))
    })
    .await
}

/// Check the values the user submitted for a CreateRecord call waiting for their approval, and keep them until they
/// approve it. The table is the one the server kept for the call, whatever the page sent.
pub async fn submit_record(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let conversation = owned(conversation, &user)?;
    let table = pending_table(&conversation, &call.tool_call).await?;
    let input: Map<String, Value> = request.json().unwrap_or_default();

    let values = with_form(
        &conversation,
        &table,
        &tunnels,
        &schemas,
        async |browser, form| match form.validate(&mut browser.database, &input).await {
            Ok(values) => Ok(values),
            Err(RecordError::Invalid(messages)) => {
                let mut errors = InvalidInput::new();

                for (field, message) in messages {
                    errors.add(field, message);
                }

                Err(errors.into())
            }
            Err(RecordError::Table(error)) => Err(table_error(error)),
        },
    )
    .await?;

    let submission = Submission { table, values };

    cache::put(
        &submission_key(conversation.id, &call.tool_call),
        &submission,
        SUBMISSION_HOURS.hours(),
    )
    .await?;

    Ok(Json(json!({ "data": submission })))
}

/// The table of the CreateRecord call of the conversation still waiting for the approval of the user.
async fn pending_table(conversation: &Conversation, tool_call_id: &str) -> laravel::Result<String> {
    conversation
        .messages()
        .await?
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::Tool(call)
                if call.tool_call_id == tool_call_id
                    && call.tool_name() == AgentTool::CreateRecord.name()
                    && call.state == ToolState::ApprovalRequested =>
            {
                call.input["table"].as_str().map(str::to_owned)
            }
            _ => None,
        })
        .ok_or_else(|| laravel::abort(404))
}

/// Run the work on the form of the table, on the database of the project of the conversation, then close the
/// connection. A table hidden from the agent has no form.
async fn with_form<T>(
    conversation: &Conversation,
    table: &str,
    tunnels: &Tunnels,
    schemas: &Schemas,
    work: impl AsyncFnOnce(&mut Browser, RecordForm) -> laravel::Result<T>,
) -> laravel::Result<T> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(conversation.project_id))
        .first_or_fail()
        .await?;
    let hidden_tables = config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);

    if guards::assert_table_allowed(table, hidden_tables).is_err() {
        return Err(laravel::abort(403));
    }

    let mut browser = Browser::open(&config, tunnels, schemas, false)
        .await
        .map_err(table_error)?;
    let result = match browser.table(table) {
        Ok(schema) => {
            let form = RecordForm::of(schema);

            work(&mut browser, form).await
        }
        Err(error) => Err(table_error(error)),
    };

    browser.close().await;

    result
}

/// The error of the database, shaped as the page shows it: a table that is gone is not found, any other error is a
/// validation error of the form.
fn table_error(error: TableError) -> laravel::Error {
    match error {
        TableError::NotFound => laravel::abort(404),
        TableError::Connection(error) => invalid_error("connection", error.to_string()),
        error => invalid_error("query", error.to_string()),
    }
}

fn invalid_error(field: &str, message: String) -> laravel::Error {
    let mut errors = InvalidInput::new();

    errors.add(field, message);

    errors.into()
}
