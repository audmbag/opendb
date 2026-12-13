//! The assistant of the designer of a new table: it proposes the whole table from a sentence of the user, checked by
//! the rules of the designer, to fill the form. Nothing runs: the user accepts or rejects the proposal, then creates the
//! table themselves.

use std::sync::{Mutex, PoisonError};

use genai::chat::Tool;
use laravel::db::{AnyConnection, Driver as Engine};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::ai::assistant::{self, AssistantError};
use crate::ai::instructions::language_name;
use crate::ai::tools::english;
use crate::ai::tools::{AgentTool, Toolbox};
use crate::designer::{TableDesign, catalog, reader, validator};
use crate::models::{Driver, Provider};

/// The tables named to the agent in its instructions, the others found with ListTables.
const LISTED_TABLES: usize = 200;

/// The requests the agent makes at most.
const MAX_STEPS: usize = 10;

const TOOL: &str = "ProposeTableDesign";

#[derive(Debug, Serialize)]
pub struct Suggestion {
    /// None when the agent explains why it proposes no table.
    pub design: Option<TableDesign>,
    pub explanation: String,
}

pub struct SuggestRequest<'a> {
    pub driver: Driver,
    pub prompt: &'a str,
    /// What the form of the designer holds.
    pub form: &'a Value,
    /// The tables the agent may read and reference.
    pub tables: &'a [String],
    /// The tables of the database the agent may not see, which it may not create either.
    pub hidden: &'a [String],
    pub locale: Option<&'a str>,
}

/// The table the assistant proposes from the sentence of the user.
///
/// # Errors
///
/// When the provider fails, or the agent proposed no valid table and said nothing.
pub async fn suggest(
    request: SuggestRequest<'_>,
    connection: &AnyConnection,
    provider: &Provider,
    model: &str,
    toolbox: Toolbox,
) -> Result<Suggestion, AssistantError> {
    let mut toolbox = toolbox.only(&[AgentTool::ListTables, AgentTool::FocusTable]);
    // A mutex, not a borrow of the closure: an async closure that borrows its own state makes the handler lose `Send`.
    let proposal: Mutex<Option<TableDesign>> = Mutex::new(None);
    let explanation = assistant::converse(
        provider,
        model,
        &instructions(&request),
        request.prompt,
        &mut toolbox,
        (TOOL, tool()),
        |arguments: Value| {
            let (proposal, request) = (&proposal, &request);

            async move {
                match propose(&arguments, request, connection).await {
                    Ok(design) => {
                        *proposal.lock().unwrap_or_else(PoisonError::into_inner) = Some(design);

                        json!({ "success": true }).to_string()
                    }
                    Err(errors) => json!({ "success": false, "errors": errors }).to_string(),
                }
            }
        },
        MAX_STEPS,
    )
    .await?;
    let proposal = proposal.into_inner().unwrap_or_else(PoisonError::into_inner);

    // Without a table, the agent says why: the table already exists, the request is unclear…
    if proposal.is_none() && explanation.is_empty() {
        return Err(AssistantError(json!({ "key": "tables.designer.assistant.no_design" })));
    }

    Ok(Suggestion {
        design: proposal,
        explanation,
    })
}

fn instructions(request: &SuggestRequest<'_>) -> String {
    let mut tables: Vec<String> = request.tables.iter().take(LISTED_TABLES).cloned().collect();

    if request.tables.len() > LISTED_TABLES {
        tables.push(format!(
            "… ({} more, to find with ListTables)",
            request.tables.len() - LISTED_TABLES
        ));
    }

    let tables = if tables.is_empty() {
        "(none)".to_owned()
    } else {
        tables.join(", ")
    };
    let form = serde_json::to_string(request.form).unwrap_or_else(|_| "{}".to_owned());
    let types = catalog::TYPES.join(", ");
    let language = language_name(request.locale);

    format!(
        "You design a new table of a {engine} database, in the form of the table designer of the user.
They describe the table they want, or a change to the form; you fill the form with ProposeTableDesign. Nothing runs:
they review your proposal, accept or reject it, then create the table themselves.

Tables of the database: {tables}

What the form holds now (JSON):
{form}

How to work:
- Each call of ProposeTableDesign replaces the whole form: give the complete table, with the name, every column you keep
  from the form, the primary key, the indexes and the foreign keys. Keep what the user did not ask to change.
- Keep the name of the table given in the form, unless it is empty or the user asks for another one.
- Follow the conventions of the existing tables (names in the same language and case, plural or singular, id type,
  timestamps…): read one or two of them with FocusTable. For an empty database: a snake_case plural table name,
  an auto-incremented bigInteger \"id\", \"<singular>_id\" foreign keys, created_at and updated_at timestamps.
- Column types: {types}. A string column is varchar(255) unless you give a length.
- Add a foreign key for each column that points to another table, and read that table with FocusTable first:
  the column has exactly the type of the column it references (same integer type and, on MySQL and MariaDB,
  same unsigned flag). Only reference tables of the list above, or the new table itself.
- Add an index on the columns that will be searched or sorted often, and a unique index where values must not repeat.
  A foreign key column needs no extra index.
- When the tool returns errors, fix them and call it again, until it succeeds.
- When you cannot propose a table (the request is unclear, or a table of the list already holds what they describe and they
  did not ask for another one), do not call the tool: say why and what they could ask instead.

Answer in {language}, in plain text without Markdown, in one or two short sentences: what the proposed table holds and the
choices worth checking. Never list the columns: the form shows them.",
        engine = request.driver.name(),
    )
}

fn tool() -> Tool {
    let column = json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "description": "Name of the column." },
            "type": { "type": "string", "enum": catalog::TYPES, "description": "Type of the column." },
            "length": { "type": "integer", "description": "Length of a string or char column (255 by default)." },
            "precision": { "type": "integer", "description": "Total digits of a decimal column." },
            "scale": { "type": "integer", "description": "Digits after the point of a decimal column." },
            "unsigned": { "type": "boolean", "description": "Unsigned number (MySQL and MariaDB)." },
            "nullable": { "type": "boolean", "description": "Accepts NULL. False by default." },
            "default": { "type": "string", "description": "Default value, or the SQL expression when defaultKind is \"expression\"." },
            "defaultKind": {
                "type": "string",
                "enum": validator::DEFAULT_KINDS,
                "description": "\"value\" (the default when a default is given), \"current\" for CURRENT_TIMESTAMP, \"expression\" for an SQL expression."
            },
            "autoIncrement": { "type": "boolean", "description": "Auto-incremented integer: it alone is the primary key." },
            "options": { "type": "array", "items": { "type": "string" }, "description": "Values of an enum column." },
        },
        "required": ["name"],
    });
    let index = json!({
        "type": "object",
        "properties": {
            "columns": { "type": "array", "items": { "type": "string" } },
            "unique": { "type": "boolean" },
            "name": { "type": "string", "description": "Leave empty for the default name." },
        },
        "required": ["columns"],
    });
    let foreign_key = json!({
        "type": "object",
        "properties": {
            "columns": { "type": "array", "items": { "type": "string" }, "description": "Columns of this table." },
            "referencesTable": { "type": "string" },
            "referencesColumns": { "type": "array", "items": { "type": "string" } },
            "onDelete": { "type": "string", "enum": validator::FOREIGN_KEY_ACTIONS },
            "onUpdate": { "type": "string", "enum": validator::FOREIGN_KEY_ACTIONS },
            "name": { "type": "string", "description": "Leave empty for the default name." },
        },
        "required": ["columns", "referencesTable", "referencesColumns"],
    });

    Tool::new(TOOL)
        .with_description(
            "Fills the form of the designer with the complete table: its name, every column, its primary key, its \
             indexes and its foreign keys. Nothing runs: the user reviews the proposal, accepts or rejects it, then \
             creates the table. The design is checked first: when the result lists errors, fix them and call the tool \
             again. The last valid call replaces the whole form.",
        )
        .with_schema(json!({
            "type": "object",
            "properties": {
                "table": { "type": "string", "description": "Name of the new table." },
                "columns": { "type": "array", "minItems": 1, "items": column, "description": "Every column, in their order." },
                "primaryKey": { "type": "array", "items": { "type": "string" }, "description": "The columns of the primary key. Implied by an autoIncrement column." },
                "indexes": { "type": "array", "items": index, "description": "The indexes." },
                "foreignKeys": { "type": "array", "items": foreign_key, "description": "The foreign keys." },
            },
            "required": ["table", "columns"],
        }))
}

/// The design the agent proposes, checked by the rules of the designer, or the errors to fix, in English.
async fn propose(
    arguments: &Value,
    request: &SuggestRequest<'_>,
    connection: &AnyConnection,
) -> Result<TableDesign, Vec<String>> {
    let empty = Map::new();
    let arguments = arguments.as_object().unwrap_or(&empty);
    let table = arguments
        .get("table")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();

    if table.is_empty() {
        return Err(vec![english::message("erd.assistant.errors.table_required", &[])]);
    }

    let same = |name: &String| name.eq_ignore_ascii_case(table);

    if request.hidden.iter().any(same) {
        return Err(vec![english::message(
            "erd.assistant.errors.hidden",
            &[("table", table)],
        )]);
    }

    if request.tables.iter().any(same) {
        return Err(vec![english::message(
            "erd.assistant.errors.exists",
            &[("table", table)],
        )]);
    }

    let columns: Vec<Value> = objects(arguments.get("columns")).into_iter().map(column).collect();
    let auto_increment: Vec<String> = columns
        .iter()
        .filter(|column| column["autoIncrement"].as_bool().unwrap_or(false))
        .filter_map(|column| column["name"].as_str().map(str::to_owned))
        .collect();
    let primary_key = match arguments.get("primaryKey").and_then(Value::as_array) {
        Some(keys) if !keys.is_empty() => strings(arguments.get("primaryKey")),
        _ => auto_increment.into_iter().take(1).collect(),
    };
    let indexes = without_redundant_indexes(objects(arguments.get("indexes")), &primary_key);
    let input = json!({
        "name": table,
        "columns": columns,
        "primaryKey": primary_key,
        "indexes": indexes.into_iter().map(index).collect::<Vec<_>>(),
        "foreignKeys": objects(arguments.get("foreignKeys")).into_iter().map(foreign_key).collect::<Vec<_>>(),
    });

    let design = validator::validate(&input, None).map_err(|errors| {
        errors
            .into_iter()
            .map(|(field, message)| format!("{field}: {}", english_message(&field, &message)))
            .collect::<Vec<_>>()
    })?;

    let mut errors = Vec::new();

    for foreign_key in &design.foreign_keys {
        let referenced = &foreign_key.references_table;

        if referenced != table && !request.tables.iter().any(|name| name == referenced) {
            errors.push(english::message(
                "erd.assistant.errors.reference_missing",
                &[("table", referenced)],
            ));

            continue;
        }

        let referenced_design = if referenced == table {
            Some(design.clone())
        } else {
            reader::read(connection, referenced).await.ok()
        };

        for (position, name) in foreign_key.columns.iter().enumerate() {
            let referenced_name = foreign_key
                .references_columns
                .get(position)
                .cloned()
                .unwrap_or_default();
            let Some(referenced_column) = referenced_design
                .as_ref()
                .and_then(|design| design.column(&referenced_name).cloned())
            else {
                errors.push(english::message(
                    "erd.assistant.errors.referenced_column_missing",
                    &[("table", referenced), ("column", &referenced_name)],
                ));

                continue;
            };
            let local = design.column(name);
            let checks_types = matches!(connection.driver(), Engine::MySql | Engine::MariaDb);

            if let Some(local) = local.filter(|_| checks_types)
                && !same_key_type(
                    &local.kind,
                    local.unsigned,
                    &referenced_column.kind,
                    referenced_column.unsigned,
                )
            {
                errors.push(english::message(
                    "erd.assistant.errors.key_type",
                    &[
                        ("column", name),
                        ("type", &key_type(&local.kind, local.unsigned)),
                        ("reference", &format!("{referenced}.{referenced_name}")),
                        (
                            "referenced_type",
                            &key_type(&referenced_column.kind, referenced_column.unsigned),
                        ),
                    ],
                ));
            }
        }
    }

    if errors.is_empty() { Ok(design) } else { Err(errors) }
}

/// Whether a column can reference another one on MySQL and MariaDB: two integers of the same size and sign. Other types
/// are left to the database.
fn same_key_type(kind: &str, unsigned: bool, referenced: &str, referenced_unsigned: bool) -> bool {
    if !catalog::is_integer(kind) && !catalog::is_integer(referenced) {
        return true;
    }

    kind == referenced && unsigned == referenced_unsigned
}

fn key_type(kind: &str, unsigned: bool) -> String {
    if unsigned {
        format!("{kind} unsigned")
    } else {
        kind.to_owned()
    }
}

/// A validation message in English, its field named by the last part of its path.
fn english_message(field: &str, message: &str) -> String {
    let attribute = field
        .rsplit('.')
        .find(|part| part.parse::<usize>().is_err())
        .unwrap_or(field);

    match serde_json::from_str::<Value>(message) {
        Ok(Value::Object(object)) => {
            let key = object.get("key").and_then(Value::as_str).unwrap_or_default();
            let params: Vec<(String, String)> = object
                .get("params")
                .and_then(Value::as_object)
                .map(|params| {
                    params
                        .iter()
                        .map(|(name, value)| {
                            (
                                name.clone(),
                                value.as_str().map_or_else(|| value.to_string(), str::to_owned),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut replacements: Vec<(&str, &str)> = vec![("attribute", attribute)];

            replacements.extend(params.iter().map(|(name, value)| (name.as_str(), value.as_str())));

            english::message(key, &replacements)
        }
        _ => english::message(message, &[("attribute", attribute)]),
    }
}

fn objects(value: Option<&Value>) -> Vec<&Map<String, Value>> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// A column of the designer from the few attributes the agent gives: a default value without a kind is a value, and
/// every other attribute takes the value of the form of the designer.
fn column(column: &Map<String, Value>) -> Value {
    let default = match column.get("default") {
        Some(Value::Bool(flag)) => Some(if *flag { "1".to_owned() } else { "0".to_owned() }),
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    };
    let flag = |name: &str| column.get(name).and_then(Value::as_bool).unwrap_or(false);

    json!({
        "original": null,
        "changed": false,
        "name": column.get("name").cloned().unwrap_or(Value::Null),
        "type": column.get("type").cloned().unwrap_or(Value::Null),
        "length": column.get("length").cloned().unwrap_or(Value::Null),
        "precision": column.get("precision").cloned().unwrap_or(Value::Null),
        "scale": column.get("scale").cloned().unwrap_or(Value::Null),
        "unsigned": flag("unsigned"),
        "nullable": flag("nullable"),
        "defaultKind": column
            .get("defaultKind")
            .cloned()
            .unwrap_or_else(|| json!(if default.is_none() { "none" } else { "value" })),
        "default": default,
        "autoIncrement": flag("autoIncrement"),
        "options": strings(column.get("options")),
    })
}

fn index(index: &Map<String, Value>) -> Value {
    json!({
        "original": null,
        "name": index.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()),
        "columns": strings(index.get("columns")),
        "unique": index.get("unique").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn foreign_key(foreign_key: &Map<String, Value>) -> Value {
    let action = |name: &str| {
        foreign_key
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_lowercase)
            .filter(|action| !action.is_empty() && action != "no action")
    };

    json!({
        "original": null,
        "name": foreign_key.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()),
        "columns": strings(foreign_key.get("columns")),
        "referencesTable": foreign_key.get("referencesTable").cloned().unwrap_or(Value::Null),
        "referencesColumns": strings(foreign_key.get("referencesColumns")),
        "onDelete": action("onDelete"),
        "onUpdate": action("onUpdate"),
    })
}

/// The indexes without the plain ones whose columns start the primary key or another index: the database already reads
/// those columns with it, like `customer_id` with a unique index on `customer_id, product_id`. Of two identical plain
/// indexes, the first is kept.
fn without_redundant_indexes<'a>(
    indexes: Vec<&'a Map<String, Value>>,
    primary_key: &[String],
) -> Vec<&'a Map<String, Value>> {
    let columns_of = |index: &Map<String, Value>| strings(index.get("columns"));
    let unique = |index: &Map<String, Value>| index.get("unique").and_then(Value::as_bool).unwrap_or(false);
    let starts_with = |columns: &[String], prefix: &[String]| !prefix.is_empty() && columns.starts_with(prefix);

    indexes
        .iter()
        .enumerate()
        .filter(|(position, index)| {
            let columns = columns_of(index);

            if unique(index) || columns.is_empty() {
                return true;
            }

            if starts_with(primary_key, &columns) {
                return false;
            }

            !indexes.iter().enumerate().any(|(other_position, other)| {
                let other_columns = columns_of(other);

                other_position != *position
                    && starts_with(&other_columns, &columns)
                    && (other_columns.len() > columns.len() || unique(other) || other_position < *position)
            })
        })
        .map(|(_, index)| *index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_indexes_read_with_another_one_are_left_out() {
        let indexes = [
            json!({ "columns": ["customer_id"] }),
            json!({ "columns": ["customer_id", "product_id"], "unique": true }),
            json!({ "columns": ["id"] }),
            json!({ "columns": ["status"] }),
            json!({ "columns": ["status"] }),
        ];
        let kept = without_redundant_indexes(
            indexes.iter().filter_map(Value::as_object).collect(),
            &["id".to_owned()],
        );

        assert_eq!(
            kept.into_iter()
                .map(|index| Value::Object(index.clone()))
                .collect::<Vec<_>>(),
            [indexes[1].clone(), indexes[3].clone()]
        );
    }

    #[test]
    fn integers_reference_integers_of_the_same_size_and_sign() {
        assert!(same_key_type("bigInteger", true, "bigInteger", true));
        assert!(!same_key_type("integer", true, "bigInteger", true));
        assert!(!same_key_type("bigInteger", false, "bigInteger", true));
        assert!(same_key_type("uuid", false, "char", false));
    }
}
