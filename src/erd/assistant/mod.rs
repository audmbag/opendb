//! The assistant of the ERD tab: it designs tables from what the user writes or from the picture of a diagram, and
//! changes the structure of the database through the designer of tables. Depending on the setting of the user, the
//! changes it asks for are drawn as a draft the user applies, or run at once. Its exchange is not saved.

pub mod draft;
pub mod paused;
pub mod planner;
pub mod runner;

use genai::chat::Tool;
use serde::Serialize;
use serde_json::{Value, json};

use crate::ai::instructions::{READ_ONLY_PROJECT, language_name};
use crate::ai::settings::SchemaApplyMode;
use crate::designer::agent_input::{self, column_schema, foreign_key_schema, index_schema};
use crate::designer::{DesignError, catalog};
use crate::erd::assistant::draft::SchemaDraft;
use crate::erd::assistant::planner::{ChangeKind, Planner, Problem};
use crate::erd::assistant::runner::Ran;
use crate::models::Driver;

pub const TOOL: &str = "ProposeSchemaChanges";

/// The most changes one call may ask for.
pub const MAX_CHANGES: usize = 200;

/// The tables named to the agent in its instructions, the others found with ListTables.
const LISTED_TABLES: usize = 200;

/// The instructions of the agent of the diagram.
pub fn instructions(
    driver: Driver,
    tables: &[String],
    mode: SchemaApplyMode,
    read_only: bool,
    locale: Option<&str>,
) -> String {
    let mut listed: Vec<String> = tables.iter().take(LISTED_TABLES).cloned().collect();

    if tables.len() > LISTED_TABLES {
        listed.push(format!(
            "… ({} more, to find with ListTables)",
            tables.len() - LISTED_TABLES
        ));
    }

    let tables = if listed.is_empty() {
        "(none)".to_owned()
    } else {
        listed.join(", ")
    };
    let types = catalog::TYPES.join(", ");
    let language = language_name(locale);
    let mode = match mode {
        SchemaApplyMode::Draft => {
            "Every change is first drawn as a draft in the diagram: the user applies or rejects it."
        }
        SchemaApplyMode::Additions => {
            "Changes that only add (tables, columns, indexes, keys) run at once; the others are drawn as a draft the \
             user applies or rejects."
        }
        SchemaApplyMode::Auto => "Every change runs at once, without confirmation.",
    };
    let read_only = match read_only {
        true => format!(
            "\n\nRead-only project: {READ_ONLY_PROJECT} Never call {TOOL} while the project is read-only: nothing it \
             proposes could run. You may still describe in words the tables you would create."
        ),
        false => String::new(),
    };

    format!(
        "You are the database designer of a {engine} database, in a panel next to its entity-relationship diagram.
The user asks you to create or change tables, or gives you the picture of a diagram, a whiteboard or a sketch to reproduce.
The diagram updates by itself after each change: never draw the schema in your answer.

Tables of the database: {tables}

How to work:
- Before changing a table, read its structure with FocusTable. Read the whole structure (DatabaseSchema) only when you need it.
- Follow the conventions of the existing tables (names in the same language and case, plural or singular, id type, timestamps…).
  For a new database: snake_case plural table names, an auto-incremented bigInteger \"id\", \"<singular>_id\" foreign keys.
- Make every change of a request in a single call of {TOOL}, with the foreign keys between the tables.
- Column types: {types}. A string column is varchar(255) unless you give a length.
- A foreign key column has exactly the type of the column it references, read with FocusTable: same integer type and,
  on MySQL and MariaDB, same unsigned flag (an \"int unsigned\" id is referenced by an unsigned \"integer\" column).
- From a picture: transcribe every entity, column and relationship you can read, choose the closest types, infer the foreign keys
  from the links, and say briefly what you could not read or had to guess. Give every table its primary key: a key icon,
  a \"PK\" mark or an underlined name marks a primary key column, and several of them in one table form a composite primary key
  (give them in \"primaryKey\", without autoIncrement). A link icon or an \"FK\" mark is a foreign key column.
- When the tool returns errors, nothing ran: fix them and call it again. When the user rejects the changes, ask what to change.
- Before dropping a table or a column holding data, say it clearly; never drop anything the user did not ask for.
- {mode}{read_only}

Answer in {language}, briefly: what you did or propose, in a few lines. Write the SQL keywords in UPPERCASE.",
        engine = driver.name(),
    )
}

/// The tool through which the agent changes the structure.
pub fn tool() -> Tool {
    let index = index_schema();
    let foreign_key = foreign_key_schema();
    let kinds = ["create_table", "alter_table", "drop_table", "raw_sql"];

    Tool::new(TOOL)
        .with_description(
            "Changes the structure of the database: creates, alters, renames or drops tables, columns, primary keys, \
             indexes and foreign keys, or runs another single DDL statement (view, trigger…). Put every change of one \
             request in a single call: tables referencing each other are created in the right order. The changes are \
             checked first: when the result lists errors, nothing ran; fix them and call the tool again. Depending on \
             the setting of the user, the changes run at once or are shown as a draft in the diagram that the user \
             applies or rejects. Never call the tool again with changes the user rejected.",
        )
        .with_schema(json!({
            "type": "object",
            "properties": {
                "changes": {
                    "type": "array",
                    "minItems": 1,
                    "description": "The changes, in any order.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "action": { "type": "string", "enum": kinds },
                            "table": { "type": "string", "description": "The table created, altered or dropped (not for raw_sql)." },
                            "columns": { "type": "array", "items": column_schema(false), "description": "create_table: every column." },
                            "primaryKey": { "type": "array", "items": { "type": "string" }, "description": "create_table, alter_table: the columns of the primary key. Implied by an autoIncrement column." },
                            "indexes": { "type": "array", "items": index, "description": "create_table: the indexes." },
                            "foreignKeys": { "type": "array", "items": foreign_key, "description": "create_table: the foreign keys." },
                            "rename": { "type": "string", "description": "alter_table: new name of the table." },
                            "addColumns": { "type": "array", "items": column_schema(false), "description": "alter_table: columns added." },
                            "changeColumns": { "type": "array", "items": column_schema(true), "description": "alter_table: columns renamed or changed; give only what changes." },
                            "dropColumns": { "type": "array", "items": { "type": "string" }, "description": "alter_table: names of the columns dropped." },
                            "addIndexes": { "type": "array", "items": index, "description": "alter_table: indexes added." },
                            "dropIndexes": { "type": "array", "items": { "type": "string" }, "description": "alter_table: names of the indexes dropped." },
                            "addForeignKeys": { "type": "array", "items": foreign_key, "description": "alter_table: foreign keys added." },
                            "dropForeignKeys": { "type": "array", "items": { "type": "string" }, "description": "alter_table: foreign keys dropped, by name or by column." },
                            "statement": { "type": "string", "description": "raw_sql: a single DDL statement that the other actions cannot write." },
                        },
                        "required": ["action"],
                    },
                },
            },
            "required": ["changes"],
        }))
}

/// The changes the agent asks for, as it wrote them: at most [`MAX_CHANGES`].
pub fn changes_of(arguments: &Value) -> Vec<Value> {
    arguments["changes"]
        .as_array()
        .map(|changes| changes.iter().take(MAX_CHANGES).cloned().collect())
        .unwrap_or_default()
}

/// Why the user must apply the changes before they run, as a `{key, params}` the page translates, or none for changes
/// that run at once. Changes the planner refuses run at once too: nothing changes, and the agent reads why.
pub async fn approval(planner: &Planner<'_>, changes: &[Value], mode: SchemaApplyMode) -> Option<String> {
    let plan = planner.plan(changes).await;

    if !plan.is_valid() || !mode.requires_approval(plan.is_destructive()) {
        return None;
    }

    let reason = if plan.is_destructive() {
        "erd.assistant.approval.destructive"
    } else {
        "erd.assistant.approval.draft"
    };

    Some(json!({ "key": reason, "params": {} }).to_string())
}

/// Run the changes, and tell the agent what ran, or why nothing did.
pub async fn apply(planner: &Planner<'_>, changes: &[Value]) -> String {
    let plan = planner.plan(changes).await;

    if !plan.is_valid() {
        let mut errors = plan.english_errors();

        if errors.is_empty() {
            errors.push(agent_input::english_message("", "erd.assistant.errors.empty"));
        }

        return json!({ "success": false, "errors": errors }).to_string();
    }

    match runner::apply(planner.connection, &plan).await {
        Ok(statements) => json!({
            "success": true,
            "applied": plan.changes.iter().map(|change| Ran { kind: change.kind.clone(), table: change.table.clone() }).collect::<Vec<_>>(),
            "statements": statements,
        })
        .to_string(),
        Err(refused) => {
            let (statement, message) = failure(refused.error);

            json!({
                "success": false,
                "error": agent_input::english_message("", &message),
                "statement": statement,
                "applied": refused.applied,
            })
            .to_string()
        }
    }
}

/// A change as the page reads it, before it runs.
#[derive(Debug, Serialize)]
pub struct PreviewChange {
    pub kind: ChangeKind,
    pub table: Option<String>,
    pub from: Option<String>,
    pub destructive: bool,
    pub errors: Vec<Problem>,
}

/// A reason a change cannot be made, naming the change it is about.
#[derive(Debug, Serialize)]
pub struct PreviewError {
    pub change: String,
    #[serde(flatten)]
    pub problem: Problem,
}

#[derive(Debug, Serialize)]
pub struct Failure {
    pub message: String,
    pub statement: String,
}

/// The changes read against the database, the statements they would run, and the tables they would draw.
#[derive(Debug, Serialize)]
pub struct Preview {
    pub valid: bool,
    pub destructive: bool,
    pub changes: Vec<PreviewChange>,
    pub errors: Vec<PreviewError>,
    pub statements: Vec<String>,
    pub failure: Option<Failure>,
    pub draft: SchemaDraft,
}

pub async fn preview(planner: &Planner<'_>, changes: &[Value]) -> Preview {
    let plan = planner.plan(changes).await;
    let valid = plan.is_valid();
    let mut statements = Vec::new();
    let mut failed = None;

    if valid {
        match runner::preview(planner.connection, &plan).await {
            Ok(written) => statements = written,
            Err(error) => {
                let (statement, message) = failure(error);

                failed = Some(Failure { message, statement });
            }
        }
    }

    Preview {
        valid,
        destructive: plan.is_destructive(),
        errors: plan
            .changes
            .iter()
            .flat_map(|change| {
                change.problems.iter().map(|problem| PreviewError {
                    change: change.label(),
                    problem: problem.clone(),
                })
            })
            .collect(),
        draft: draft::of(&plan, &planner.browser.schema, planner.browser.database.driver()),
        changes: plan
            .changes
            .into_iter()
            .map(|change| PreviewChange {
                kind: change.kind,
                table: change.table,
                from: change.from,
                destructive: change.destructive,
                errors: change.problems,
            })
            .collect(),
        statements,
        failure: failed,
    }
}

/// The statement the database refused and what it said.
fn failure(error: DesignError) -> (String, String) {
    match error {
        DesignError::Failed { statement, message } => (statement, message),
        DesignError::Table(error) => (String::new(), error.to_string()),
        DesignError::Invalid(errors) => (
            String::new(),
            errors
                .into_iter()
                .map(|(field, message)| format!("{field}: {}", agent_input::english_message(&field, &message)))
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_designer_of_a_read_only_project_is_told_to_change_nothing() {
        let tables = ["customers".to_owned()];
        let writable = instructions(Driver::Sqlite, &tables, SchemaApplyMode::Draft, false, None);
        let read_only = instructions(Driver::Sqlite, &tables, SchemaApplyMode::Draft, true, None);

        assert!(!writable.contains("Read-only project"));
        assert!(read_only.contains("Read-only project: The project is read-only"));
        assert!(read_only.contains(&format!("Never call {TOOL} while the project is read-only")));
    }
}
