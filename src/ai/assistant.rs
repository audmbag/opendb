//! A short task of the agent outside the chat, such as writing a query in the console or reviewing a statement of the SQL
//! editor: it reads the schema with its tools, then gives its answer as the arguments of the `Answer` tool. Every
//! provider calls tools, where structured outputs, and their mix with tools, differ from one provider to the next.

use std::time::Instant;

use genai::Client;
use genai::chat::{ChatMessage, ChatOptions, ChatRequest, ChatResponse, Tool, ToolCall, ToolResponse};
use serde_json::{Map, Value, json};

use crate::ai::failure;
use crate::ai::tools::Toolbox;
use crate::ai::usage::Run;
use crate::models::{AiFeature, Provider};

/// The tool giving the answer, whose arguments are the fields of the answer.
const ANSWER_TOOL: &str = "Answer";

/// A field of the answer: its name and what it holds, told to the model.
pub type Field = (&'static str, &'static str);

/// Why the agent gave no answer, a `{key, params}` the page translates.
#[derive(Debug)]
pub struct AssistantError(pub Value);

/// Ask the model the task, with the tools of the toolbox, and give the fields of its answer, each a text. The model
/// stops after `max_steps` requests.
///
/// # Errors
///
/// When the provider fails, or the model gives no answer within its steps.
#[allow(clippy::too_many_arguments)]
pub async fn answer(
    provider: &Provider,
    model: &str,
    feature: AiFeature,
    instructions: &str,
    prompt: &str,
    fields: &[Field],
    toolbox: &mut Toolbox,
    max_steps: usize,
) -> Result<Map<String, Value>, AssistantError> {
    let answer = structured(
        provider,
        model,
        feature,
        instructions,
        prompt,
        text_fields(fields),
        toolbox,
        max_steps,
    )
    .await?;

    Ok(fields_of(&answer, fields))
}

/// Ask the model the task, with the tools of the toolbox, and give its answer: an object of the JSON schema given,
/// which the caller checks, since a model may stray from it. The model stops after `max_steps` requests.
///
/// # Errors
///
/// When the provider fails, or the model gives no answer within its steps.
#[allow(clippy::too_many_arguments)]
pub async fn structured(
    provider: &Provider,
    model: &str,
    feature: AiFeature,
    instructions: &str,
    prompt: &str,
    schema: Value,
    toolbox: &mut Toolbox,
    max_steps: usize,
) -> Result<Value, AssistantError> {
    let client = Client::new().map_err(|_| no_answer())?;
    let mut tools = toolbox.definitions();

    tools.push(
        Tool::new(ANSWER_TOOL)
            .with_description("Give your answer to the user. Call it once, at the end.")
            .with_schema(schema),
    );

    let mut request = ChatRequest::default()
        .with_system(format!(
            "{instructions}\n\nOnce you know the answer, give it by calling the {ANSWER_TOOL} tool: never as a plain message."
        ))
        .append_message(ChatMessage::user(prompt))
        .with_tools(tools);
    let options = ChatOptions::default().with_normalize_reasoning_content(true);
    let run = Run::new(&provider.id, model, feature);

    for _ in 0..max_steps {
        let response = call(&client, provider, model, &request, &options, &run).await?;
        let calls: Vec<ToolCall> = response.content.tool_calls().into_iter().cloned().collect();

        if let Some(answer) = calls.iter().find(|call| call.fn_name == ANSWER_TOOL) {
            return object_of(&answer.fn_arguments).ok_or_else(no_answer);
        }

        if calls.is_empty() {
            // A model that wrote its answer as JSON rather than calling the tool still answered.
            return response
                .content
                .first_text()
                .and_then(json_object)
                .ok_or_else(no_answer);
        }

        request = request.append_message(ChatMessage::assistant(response.content));

        for call in &calls {
            let output = toolbox
                .call_with_id(&call.call_id, &call.fn_name, &call.fn_arguments)
                .await;

            request = request.append_message(ChatMessage::from(ToolResponse::new(&call.call_id, output)));
        }
    }

    Err(no_answer())
}

/// Ask the model the task, with the tools of the toolbox and one tool of the caller, named, whose calls `handle` answers, and
/// give the text the model ends with. The model stops after `max_steps` requests.
///
/// # Errors
///
/// When the provider fails, or the model is still calling tools after its steps.
#[allow(clippy::too_many_arguments)]
pub async fn converse<Answer: Future<Output = String>>(
    provider: &Provider,
    model: &str,
    feature: AiFeature,
    instructions: &str,
    prompt: &str,
    toolbox: &mut Toolbox,
    (name, tool): (&str, Tool),
    mut handle: impl FnMut(Value) -> Answer,
    max_steps: usize,
) -> Result<String, AssistantError> {
    let client = Client::new().map_err(|_| no_answer())?;
    let mut tools = toolbox.definitions();

    tools.push(tool);

    let mut request = ChatRequest::default()
        .with_system(instructions)
        .append_message(ChatMessage::user(prompt))
        .with_tools(tools);
    let options = ChatOptions::default().with_normalize_reasoning_content(true);
    let run = Run::new(&provider.id, model, feature);

    for _ in 0..max_steps {
        let response = call(&client, provider, model, &request, &options, &run).await?;
        let calls: Vec<ToolCall> = response.content.tool_calls().into_iter().cloned().collect();

        if calls.is_empty() {
            return Ok(response.content.first_text().unwrap_or_default().trim().to_owned());
        }

        request = request.append_message(ChatMessage::assistant(response.content));

        for call in &calls {
            let output = if call.fn_name == name {
                let arguments = match &call.fn_arguments {
                    Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
                    other => other.clone(),
                };

                handle(arguments).await
            } else {
                toolbox
                    .call_with_id(&call.call_id, &call.fn_name, &call.fn_arguments)
                    .await
            };

            request = request.append_message(ChatMessage::from(ToolResponse::new(&call.call_id, output)));
        }
    }

    Err(no_answer())
}

/// A call to the model, recorded once it ends.
async fn call(
    client: &Client,
    provider: &Provider,
    model: &str,
    request: &ChatRequest,
    options: &ChatOptions,
    run: &Run,
) -> Result<ChatResponse, AssistantError> {
    let started = Instant::now();

    match client
        .exec_chat(provider.service_target(model), request.clone(), Some(options))
        .await
    {
        Ok(response) => {
            run.answered(started, Some(&response.usage)).await;

            Ok(response)
        }
        Err(error) => {
            run.failed(started).await;

            Err(AssistantError(
                failure::message(&error).unwrap_or_else(|| no_answer().0),
            ))
        }
    }
}

fn no_answer() -> AssistantError {
    AssistantError(json!({ "key": "tables.console.errors.no_answer" }))
}

/// The schema of an answer whose fields are texts.
fn text_fields(fields: &[Field]) -> Value {
    let properties: Map<String, Value> = fields
        .iter()
        .map(|(name, description)| {
            (
                (*name).to_owned(),
                json!({ "type": "string", "description": description }),
            )
        })
        .collect();
    let required: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();

    json!({ "type": "object", "properties": properties, "required": required })
}

/// The arguments of the answer, which some providers give as JSON text.
fn object_of(arguments: &Value) -> Option<Value> {
    match arguments {
        Value::String(text) => json_object(text),
        Value::Object(_) => Some(arguments.clone()),
        _ => None,
    }
}

/// The fields asked for, each a text: an empty one for a field the model left out.
fn fields_of(arguments: &Value, fields: &[Field]) -> Map<String, Value> {
    let arguments = object_of(arguments).unwrap_or_default();

    fields
        .iter()
        .map(|(name, _)| {
            let value = match arguments.get(name) {
                Some(Value::String(text)) => text.trim().to_owned(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            };

            ((*name).to_owned(), Value::String(value))
        })
        .collect()
}

/// The JSON object a text holds, alone or in a Markdown block.
fn json_object(text: &str) -> Option<Value> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;

    serde_json::from_str::<Value>(text.get(start..=end)?)
        .ok()
        .filter(Value::is_object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fields_of_an_answer_are_texts() {
        let fields: [Field; 2] = [("sql", ""), ("explanation", "")];

        assert_eq!(
            Value::Object(fields_of(&json!({ "sql": " SELECT 1; ", "extra": 1 }), &fields)),
            json!({ "sql": "SELECT 1;", "explanation": "" })
        );
        assert_eq!(
            Value::Object(fields_of(&json!("{\"sql\": \"x\", \"explanation\": \"y\"}"), &fields)),
            json!({ "sql": "x", "explanation": "y" })
        );
        assert_eq!(
            json_object("Here:\n```json\n{\"sql\": \"SELECT 1\"}\n```"),
            Some(json!({ "sql": "SELECT 1" }))
        );
        assert_eq!(json_object("no json"), None);
    }
}
