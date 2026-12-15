//! The forms the user fills before approving a call of the agent: the row of a CreateRecord call, the mail of a SendMail
//! call. What they submit is checked, then kept until they approve the call, which writes or sends it.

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
use crate::exports::Destination;
use crate::http::handlers::conversations::owned;
use crate::mail::attachments::{self, MAX_TOTAL_BYTES};
use crate::mail::{self, OutgoingMail};
use crate::models::{Conversation, DriverConfig, MessagePart, Project, ToolState, User, is_valid_address, normalized};
use crate::privileges::Privilege;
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

    with_form(&conversation, &user, &table, &tunnels, &schemas, async |_, form| {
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
        &user,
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

/// The mail the user edited in the form of a SendMail call.
#[laravel::input]
#[validate(authenticated)]
pub struct MailFormInput {
    #[validate(
        required.message("validation.required"),
        max_items(10).message(r#"{"key":"validation.max.array","params":{"max":":max"}}"#),
    )]
    pub to: Vec<String>,
    #[validate(
        required.message("validation.required"),
        max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub subject: String,
    #[validate(
        required.message("validation.required"),
        max_length(20000).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub body: String,
    #[serde(default)]
    pub attachments: Vec<String>,
}

/// The attachments a SendMail call waiting for the approval of the user proposes, each with what the form shows of
/// it, and the most they may weigh together.
pub async fn mail_attachments(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<Json<Value>> {
    let conversation = owned(conversation, &user)?;
    let input = pending_input(&conversation, &call.tool_call, AgentTool::SendMail).await?;
    let exports = exports_of(&conversation, &user).await?;
    let proposal = OutgoingMail::from_value(&input);

    Ok(Json(json!({
        "data": {
            "files": attachments::describe(&exports, &proposal.attachments),
            "maxTotalBytes": MAX_TOTAL_BYTES,
        },
    })))
}

/// Check the mail the user edited for a SendMail call waiting for their approval, and keep it until they approve it.
pub async fn submit_mail(
    conversation: Conversation,
    Params(call): Params<ToolCall>,
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<MailFormInput>,
) -> laravel::Result<Json<Value>> {
    let conversation = owned(conversation, &user)?;

    pending_input(&conversation, &call.tool_call, AgentTool::SendMail).await?;

    // Each address the user typed wrong is pointed at in the list, by its place.
    let mut errors = InvalidInput::new();

    for (index, email) in input.to.iter().enumerate() {
        let email = normalized(email);

        if !email.is_empty() && !is_valid_address(&email) {
            errors.add(
                format!("to.{index}"),
                json!({ "key": "mail.errors.invalid_address", "params": { "email": email } }).to_string(),
            );
        }
    }

    if !errors.is_empty() {
        return Err(errors.into());
    }

    let exports = exports_of(&conversation, &user).await?;
    let submitted = OutgoingMail::from_value(&json!({
        "to": input.to,
        "subject": input.subject,
        "body": input.body,
        "attachments": input.attachments,
    }));
    let mail = match mail::validate(user.id, submitted, &exports).await {
        Ok(mail) => mail,
        Err(error) => return Err(invalid_error(error.field, error.translatable())),
    };

    cache::put(
        &mail::submission_key(conversation.id, &call.tool_call),
        &mail,
        mail::SUBMISSION_HOURS.hours(),
    )
    .await?;

    Ok(Json(json!({ "data": mail })))
}

/// The exports folder of the user in the working folder of the project of the conversation.
async fn exports_of(conversation: &Conversation, user: &User) -> laravel::Result<Destination> {
    let project = Project::query()
        .filter(Project::id.eq(conversation.project_id))
        .first_or_fail()
        .await?;

    Ok(Destination::of(&project.path, user.id))
}

/// The table of the CreateRecord call of the conversation still waiting for the approval of the user.
async fn pending_table(conversation: &Conversation, tool_call_id: &str) -> laravel::Result<String> {
    pending_input(conversation, tool_call_id, AgentTool::CreateRecord)
        .await?
        .get("table")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| laravel::abort(404))
}

/// The arguments of the call of the tool in the conversation still waiting for the approval of the user.
async fn pending_input(conversation: &Conversation, tool_call_id: &str, tool: AgentTool) -> laravel::Result<Value> {
    conversation
        .messages()
        .await?
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::Tool(call)
                if call.tool_call_id == tool_call_id
                    && call.tool_name() == tool.name()
                    && call.state == ToolState::ApprovalRequested =>
            {
                Some(call.input.clone())
            }
            _ => None,
        })
        .ok_or_else(|| laravel::abort(404))
}

/// Run the work on the form of the table, on the database of the project of the conversation, then close the
/// connection. A table hidden from the agent has no form, nor one the user may not insert into.
async fn with_form<T>(
    conversation: &Conversation,
    user: &User,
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

    let mut browser = Browser::open_for(&config, user, tunnels, schemas, false)
        .await
        .map_err(table_error)?;
    let allowed = if browser.is_out_of_reach(table) {
        Err(TableError::NotFound)
    } else {
        browser.require(Privilege::Insert, Some(table))
    };
    let result = match allowed.and_then(|()| browser.table(table)) {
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
        TableError::Denied(denial) => laravel::abort_with(403, denial.message()),
        TableError::Connection(error) => invalid_error("connection", error.to_string()),
        error => invalid_error("query", error.to_string()),
    }
}

fn invalid_error(field: &str, message: String) -> laravel::Error {
    let mut errors = InvalidInput::new();

    errors.add(field, message);

    errors.into()
}
