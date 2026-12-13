//! The columns, indexes and foreign keys of a table as the agents write them, in a short form: the JSON schemas they
//! fill, and the values of the form of the designer they become.

use serde_json::{Map, Value, json};

use crate::ai::tools::english;
use crate::designer::{catalog, validator};

/// The attributes of a column an agent may give.
pub const COLUMN_ATTRIBUTES: [&str; 10] = [
    "type",
    "length",
    "precision",
    "scale",
    "unsigned",
    "nullable",
    "default",
    "defaultKind",
    "autoIncrement",
    "options",
];

/// A column as the agent writes it. `is_change` tells a column that already exists and is changed, which may then be
/// renamed.
pub fn column_schema(is_change: bool) -> Value {
    let mut properties = json!({
        "name": {
            "type": "string",
            "description": if is_change { "Current name of the column." } else { "Name of the column." },
        },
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
    });

    if is_change {
        properties["newName"] = json!({ "type": "string", "description": "New name, to rename the column." });
    }

    json!({ "type": "object", "properties": properties, "required": ["name"] })
}

pub fn index_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "columns": { "type": "array", "items": { "type": "string" } },
            "unique": { "type": "boolean" },
            "name": { "type": "string", "description": "Leave empty for the default name." },
        },
        "required": ["columns"],
    })
}

pub fn foreign_key_schema() -> Value {
    json!({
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
    })
}

/// The objects of a list, the other values left out.
pub fn objects(value: Option<&Value>) -> Vec<&Map<String, Value>> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// The texts of a list, the other values left out.
pub fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// A column of the designer from the few attributes the agent gives: a default value without a kind is a value, and
/// every other attribute takes the value of the form of the designer. The column is a new one.
pub fn column(column: &Map<String, Value>) -> Value {
    let default = match column.get("default") {
        Some(Value::Bool(flag)) => Some(if *flag { "1".to_owned() } else { "0".to_owned() }),
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    };
    let flag = |name: &str| column.get(name).and_then(Value::as_bool).unwrap_or(false);
    let value = |name: &str| column.get(name).cloned().unwrap_or(Value::Null);

    json!({
        "original": null,
        "changed": false,
        "name": value("name"),
        "type": value("type"),
        "length": value("length"),
        "precision": value("precision"),
        "scale": value("scale"),
        "unsigned": flag("unsigned"),
        "nullable": flag("nullable"),
        "defaultKind": column
            .get("defaultKind")
            .filter(|kind| !kind.is_null())
            .cloned()
            .unwrap_or_else(|| json!(if default.is_none() { "none" } else { "value" })),
        "default": default,
        "autoIncrement": flag("autoIncrement"),
        "options": strings(column.get("options")),
    })
}

pub fn index(index: &Map<String, Value>) -> Value {
    json!({
        "original": null,
        "name": index.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()),
        "columns": strings(index.get("columns")),
        "unique": index.get("unique").and_then(Value::as_bool).unwrap_or(false),
    })
}

pub fn foreign_key(foreign_key: &Map<String, Value>) -> Value {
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

/// Whether a column can reference another one on MySQL and MariaDB: two integers of the same size and sign. Other types
/// are left to the database.
pub fn same_key_type(kind: &str, unsigned: bool, referenced: &str, referenced_unsigned: bool) -> bool {
    if !catalog::is_integer(kind) && !catalog::is_integer(referenced) {
        return true;
    }

    kind == referenced && unsigned == referenced_unsigned
}

pub fn key_type(kind: &str, unsigned: bool) -> String {
    if unsigned {
        format!("{kind} unsigned")
    } else {
        kind.to_owned()
    }
}

/// The messages of the values the validator refused, in English for the model, each one naming its field.
pub fn english_errors(errors: Vec<(String, String)>) -> Vec<String> {
    errors
        .into_iter()
        .map(|(field, message)| format!("{field}: {}", english_message(&field, &message)))
        .collect()
}

/// A validation message in English, its field named by the last part of its path.
pub fn english_message(field: &str, message: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_reference_integers_of_the_same_size_and_sign() {
        assert!(same_key_type("bigInteger", true, "bigInteger", true));
        assert!(!same_key_type("integer", true, "bigInteger", true));
        assert!(!same_key_type("bigInteger", false, "bigInteger", true));
        assert!(same_key_type("uuid", false, "char", false));
    }
}
