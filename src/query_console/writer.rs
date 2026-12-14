//! The statements the user describes in their words, written by the agent to be put in the console. The user reads them,
//! then runs them: the agent runs nothing.

use serde::Serialize;
use serde_json::{Value, json};

use crate::ai::assistant::{self, AssistantError, Field};
use crate::ai::instructions::language_name;
use crate::ai::tools::{AgentTool, Toolbox};
use crate::models::{AiFeature, Driver, Provider};

/// Beyond this many tables, the agent finds the others with its ListTables tool.
pub const LISTED_TABLES: usize = 300;

/// Only the end of a long script is sent: it is where the user usually works.
pub const SCRIPT_LENGTH: usize = 6000;

/// The requests the agent makes at most.
const MAX_STEPS: usize = 8;

const FIELDS: [Field; 2] = [
    ("sql", "The statements alone, without a Markdown block or a comment."),
    ("explanation", "One sentence saying what the statements do."),
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WrittenQuery {
    pub sql: String,
    pub explanation: String,
}

pub struct WriteRequest<'a> {
    pub driver: Driver,
    pub prompt: &'a str,
    pub script: &'a str,
    pub tables: &'a [String],
    pub locale: Option<&'a str>,
    /// Whether the project is read-only: the statements that change the database will be refused when run.
    pub read_only: bool,
}

/// Write the statements the user describes.
///
/// # Errors
///
/// When the provider fails, or the agent writes no statement.
pub async fn write(
    request: WriteRequest<'_>,
    provider: &Provider,
    model: &str,
    toolbox: Toolbox,
) -> Result<WrittenQuery, AssistantError> {
    let mut toolbox = toolbox.only(&[AgentTool::ListTables, AgentTool::FocusTable]);
    let answer = assistant::answer(
        provider,
        model,
        AiFeature::QueryWriter,
        &instructions(&request),
        request.prompt,
        &FIELDS,
        &mut toolbox,
        MAX_STEPS,
    )
    .await?;
    let text = |name: &str| answer.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
    let sql = text("sql");

    if sql.is_empty() {
        return Err(AssistantError(
            json!({ "key": "tables.console.errors.no_query_written" }),
        ));
    }

    Ok(WrittenQuery {
        sql,
        explanation: text("explanation"),
    })
}

fn instructions(request: &WriteRequest<'_>) -> String {
    let engine = request.driver.name();
    let mut tables: Vec<String> = request.tables.iter().take(LISTED_TABLES).cloned().collect();

    if request.tables.len() > LISTED_TABLES {
        tables.push(format!(
            "… ({} more, to find with ListTables)",
            request.tables.len() - LISTED_TABLES
        ));
    }

    let script = script_end(request.script.trim());
    let script = if script.is_empty() { "(empty)" } else { script };
    let language = language_name(request.locale);
    let read_only = match request.read_only {
        true => {
            "\n- The project is read-only: only reads run in the console, someone who manages the project turns it off \
                 with the \"Read-only\" switch (\"Lecture seule\" in French) in the bar at the top of the page. When the \
                 statements change the database, the explanation says first, clearly, that they will be refused while the \
                 project is read-only."
        }
        false => "",
    };

    format!(
        "You write SQL queries for a {engine} database, in the SQL console of the user. They describe what they want,
you write the statements, they read them again and then run them themselves. You run nothing.

Tables of the database: {tables}

Script already in the console:
{script}

Rules:
- Check the columns of the tables with the FocusTable tool before using them: do not invent any name.
- Write valid SQL for {engine}, with keywords, types and functions in UPPERCASE, each statement ended by a semicolon.
- Put the names of tables and columns between the quotes of the engine when they are reserved words or contain special characters.
- Always limit a read that can return many rows (LIMIT 100 by default).
- If the request relies on the script already there (\"add a filter\", \"the same for…\"), write the new complete version.
- sql: the statements alone, without a Markdown block or a comment.
- explanation: one sentence in {language} that says what the statements do, and warns if they change or delete data.{read_only}",
        tables = tables.join(", "),
    )
}

/// The last [`SCRIPT_LENGTH`] characters of the script.
fn script_end(script: &str) -> &str {
    let count = script.chars().count();

    if count <= SCRIPT_LENGTH {
        return script;
    }

    script
        .char_indices()
        .nth(count - SCRIPT_LENGTH)
        .map_or(script, |(index, _)| &script[index..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instructions_list_the_tables_and_the_end_of_the_script() {
        let tables: Vec<String> = (0..LISTED_TABLES + 2).map(|index| format!("t{index}")).collect();
        let script = format!("{}fin", "é".repeat(SCRIPT_LENGTH));
        let instructions = instructions(&WriteRequest {
            driver: Driver::Pgsql,
            prompt: "",
            script: &script,
            tables: &tables,
            locale: Some("fr-BE"),
            read_only: false,
        });

        assert!(instructions.contains("t299, … (2 more, to find with ListTables)"));
        assert!(instructions.contains(&format!("{}fin", "é".repeat(SCRIPT_LENGTH - 3))));
        assert!(instructions.contains("one sentence in French"));
        assert!(instructions.contains("for a PostgreSQL database"));
        assert!(!instructions.contains("read-only"));

        let read_only = super::instructions(&WriteRequest {
            driver: Driver::Pgsql,
            prompt: "",
            script: "",
            tables: &tables,
            locale: None,
            read_only: true,
        });

        assert!(read_only.contains("The project is read-only"));
    }
}
