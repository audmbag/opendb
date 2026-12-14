//! A statement of the editor read by the agent: fixed after the error the database gave, explained, or made faster with
//! its execution plan. The agent only writes: the user reads its version, then puts it in the script and runs it.

use laravel::prelude::Enum;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ai::assistant::{self, AssistantError, Field};
use crate::ai::instructions::language_name;
use crate::ai::tools::{AgentTool, Toolbox};
use crate::models::{AiFeature, Driver, Provider};

/// The requests the agent makes at most.
const MAX_STEPS: usize = 8;

const FIELDS: [Field; 2] = [
    ("explanation", "Your explanation, in plain text."),
    (
        "sql",
        "The statements alone, without a Markdown block or a comment, or an empty string.",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    Fix,
    Explain,
    Optimize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Review {
    pub explanation: String,
    pub sql: Option<String>,
}

pub struct ReviewRequest<'a> {
    pub driver: Driver,
    pub mode: ReviewMode,
    pub sql: &'a str,
    /// The message of the database, to fix.
    pub error: Option<&'a str>,
    /// The summary of the execution plan, to optimize: none when the statement has no plan, like an UPDATE.
    pub plan: Option<&'a Value>,
    pub locale: Option<&'a str>,
}

/// Review the statement in the mode the user chose.
///
/// # Errors
///
/// When the provider fails, or the agent explains nothing.
pub async fn review(
    request: ReviewRequest<'_>,
    provider: &Provider,
    model: &str,
    toolbox: Toolbox,
) -> Result<Review, AssistantError> {
    let mut toolbox = toolbox.only(&[AgentTool::ListTables, AgentTool::FocusTable]);
    let prompt = match request.mode {
        ReviewMode::Fix => "Fix this statement.",
        ReviewMode::Explain => "Explain this statement.",
        ReviewMode::Optimize => "Optimize this statement.",
    };
    let answer = assistant::answer(
        provider,
        model,
        AiFeature::QueryReviewer,
        &instructions(&request),
        prompt,
        &FIELDS,
        &mut toolbox,
        MAX_STEPS,
    )
    .await?;
    let text = |name: &str| answer.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
    let explanation = text("explanation");
    let sql = text("sql");

    if explanation.is_empty() {
        return Err(AssistantError(json!({ "key": "tables.console.errors.no_answer" })));
    }

    Ok(Review {
        explanation,
        sql: (!sql.is_empty()).then_some(sql),
    })
}

fn instructions(request: &ReviewRequest<'_>) -> String {
    let engine = request.driver.name();
    let language = language_name(request.locale);
    let task = match request.mode {
        ReviewMode::Fix => format!(
            "The database refused this statement with the following error:
{}

Find the cause and write the fixed statement. Check the names of the tables and columns with FocusTable.
explanation: the cause of the error and what you changed, in two or three sentences.",
            request.error.unwrap_or_default()
        ),
        ReviewMode::Explain => "Explain what this statement does, step by step, for someone who knows SQL poorly: the tables read, the joins,
the filters, the groupings and what the result returns. Warn if it changes or deletes data.
sql: empty, unless the statement has an obvious flaw; then write its fixed version."
            .to_owned(),
        ReviewMode::Optimize => format!(
            "Make this statement faster without changing its result. Summary of its execution plan:
{}

Rely on the alerts of the plan. Rewrite the statement if another way of writing it is more efficient, and propose
the useful indexes (CREATE INDEX …) after it, each one ended by a semicolon: they are not created without the user.
explanation: what is costly in the plan and what your version and your indexes change.
sql: empty if the statement is already efficient.",
            request.plan.map_or_else(
                || "(unavailable: only a SELECT query has a plan)".to_owned(),
                |plan| serde_json::to_string_pretty(plan).unwrap_or_default()
            )
        ),
    };

    format!(
        "You review an SQL statement written in the SQL editor of the user, for a {engine} database. You run nothing.

Statement:
{sql}

{task}

Rules:
- Write valid SQL for {engine}, with keywords, types and functions in UPPERCASE, each statement ended by a semicolon.
- Do not invent any table or column name: check them with FocusTable.
- sql: the statements alone, without a Markdown block or a comment, or an empty string.
- explanation: in {language}, in plain text, without Markdown.",
        sql = request.sql,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_gives_its_task() {
        let request = |mode, error, plan| ReviewRequest {
            driver: Driver::Mysql,
            mode,
            sql: "SELECT * FROM t",
            error,
            plan,
            locale: None,
        };
        let plan = json!({ "alerts": ["full scan"] });

        assert!(
            instructions(&request(ReviewMode::Fix, Some("Unknown column"), None)).contains("error:\nUnknown column")
        );
        assert!(instructions(&request(ReviewMode::Explain, None, None)).contains("knows SQL poorly"));
        assert!(instructions(&request(ReviewMode::Optimize, None, Some(&plan))).contains("\"full scan\""));
        assert!(instructions(&request(ReviewMode::Optimize, None, None)).contains("(unavailable"));
    }
}
