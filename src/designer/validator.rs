//! The rules a design of the designer follows, whether it comes from its form or from the assistant, and the design
//! they give once its values are normalized. The messages are the keys of lang/, as the page translates them.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::designer::{ColumnDesign, DefaultKind, ForeignKeyDesign, IndexDesign, TableDesign, catalog};

/// A name written without quotes by every engine. An existing name the user keeps is accepted as it is.
pub static IDENTIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}_][\p{L}\p{N}_$]*$").expect("the pattern of an identifier is valid"));

pub const FOREIGN_KEY_ACTIONS: [&str; 5] = ["cascade", "restrict", "set null", "set default", "no action"];

pub const DEFAULT_KINDS: [&str; 4] = ["none", "value", "current", "expression"];

pub const MAX_COLUMNS: usize = 500;

/// The refused values, by field.
pub type Errors = Vec<(String, String)>;

/// The design checked and normalized. `table` is the name the table has in the database, none for a new one.
///
/// # Errors
///
/// The messages of the refused values, by field.
pub fn validate(input: &Value, table: Option<&str>) -> Result<TableDesign, Errors> {
    let mut errors = Errors::new();
    let empty = Map::new();
    let input = input.as_object().unwrap_or(&empty);

    check_name(&mut errors, "name", input.get("name"), table);

    let columns = check_columns(&mut errors, input.get("columns"));
    let names: Vec<String> = columns
        .iter()
        .filter_map(|column| column.get("name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();

    check_primary_key(&mut errors, input.get("primaryKey"), &names);
    check_indexes(&mut errors, input.get("indexes"), &names);
    check_foreign_keys(&mut errors, input.get("foreignKeys"), &names);
    check_spanning(&mut errors, &columns, input.get("primaryKey"), input.get("foreignKeys"));

    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(normalize(input))
}

fn message(key: &str, params: Value) -> String {
    json!({ "key": key, "params": params }).to_string()
}

fn required() -> String {
    "validation.required".to_owned()
}

fn is_blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        _ => false,
    }
}

/// A required name of at most 64 characters, written without quotes unless the database already holds it.
fn check_name(errors: &mut Errors, field: &str, value: Option<&Value>, kept: Option<&str>) {
    if is_blank(value) {
        errors.push((field.to_owned(), required()));

        return;
    }

    let Some(name) = value.and_then(Value::as_str) else {
        errors.push((field.to_owned(), "validation.string".to_owned()));

        return;
    };

    if name.chars().count() > 64 {
        errors.push((field.to_owned(), message("validation.max.string", json!({ "max": 64 }))));
    } else if Some(name) != kept && !IDENTIFIER.is_match(name) {
        errors.push((field.to_owned(), "requests.identifier".to_owned()));
    }
}

fn check_boolean(errors: &mut Errors, field: String, value: Option<&Value>) {
    if !matches!(value, None | Some(Value::Null | Value::Bool(_))) {
        errors.push((field, "validation.boolean".to_owned()));
    }
}

/// A whole number between `min` and `max`, when given.
fn check_number(errors: &mut Errors, field: String, value: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    match value {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_i64() {
            None => {
                errors.push((field, "validation.integer".to_owned()));

                None
            }
            Some(number) if number < min => {
                errors.push((field, message("validation.min.numeric", json!({ "min": min }))));

                None
            }
            Some(number) if number > max => {
                errors.push((field, message("validation.max.numeric", json!({ "max": max }))));

                None
            }
            Some(number) => Some(number),
        },
    }
}

/// The list of texts, each one of the `allowed` when given.
fn check_strings(errors: &mut Errors, field: &str, value: Option<&Value>, allowed: Option<&[String]>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        if !matches!(value, None | Some(Value::Null)) {
            errors.push((field.to_owned(), "validation.array".to_owned()));
        }

        return Vec::new();
    };

    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item.as_str() {
            Some(text) if allowed.is_none_or(|allowed| allowed.iter().any(|name| name == text)) => {
                Some(text.to_owned())
            }
            Some(_) => {
                errors.push((format!("{field}.{index}"), "validation.in".to_owned()));

                None
            }
            None => {
                errors.push((format!("{field}.{index}"), "validation.string".to_owned()));

                None
            }
        })
        .collect()
}

/// The columns, each an object: the ones that are not are refused, and left out of the other checks.
fn check_columns<'a>(errors: &mut Errors, value: Option<&'a Value>) -> Vec<&'a Map<String, Value>> {
    let Some(items) = value.and_then(Value::as_array).filter(|items| !items.is_empty()) else {
        errors.push(("columns".to_owned(), "requests.design.columns".to_owned()));

        return Vec::new();
    };

    if items.len() > MAX_COLUMNS {
        errors.push((
            "columns".to_owned(),
            message("validation.max.array", json!({ "max": MAX_COLUMNS })),
        ));
    }

    let mut seen = HashSet::new();
    let mut columns = Vec::new();

    for (index, item) in items.iter().enumerate() {
        let field = |name: &str| format!("columns.{index}.{name}");
        let Some(column) = item.as_object() else {
            errors.push((format!("columns.{index}"), "validation.array".to_owned()));

            continue;
        };

        columns.push(column);

        let original = column.get("original").and_then(Value::as_str);

        check_name(errors, &field("name"), column.get("name"), original);

        if let Some(name) = column.get("name").and_then(Value::as_str)
            && !seen.insert(name.to_lowercase())
        {
            errors.push((field("name"), "requests.design.distinct".to_owned()));
        }

        let kind = column.get("type").and_then(Value::as_str);

        match kind {
            None if is_blank(column.get("type")) => errors.push((field("type"), required())),
            Some(kind) if catalog::TYPES.contains(&kind) || kind == catalog::CUSTOM => {}
            _ => errors.push((field("type"), "validation.in".to_owned())),
        }

        check_number(errors, field("length"), column.get("length"), 1, 65535);

        let precision = check_number(errors, field("precision"), column.get("precision"), 1, 65);

        if let Some(scale) = check_number(errors, field("scale"), column.get("scale"), 0, 30)
            && precision.is_some_and(|precision| scale > precision)
        {
            errors.push((field("scale"), "requests.design.scale".to_owned()));
        }

        for flag in ["changed", "unsigned", "nullable", "autoIncrement"] {
            check_boolean(errors, field(flag), column.get(flag));
        }

        let default_kind = column.get("defaultKind").and_then(Value::as_str);

        match default_kind {
            None if is_blank(column.get("defaultKind")) => errors.push((field("defaultKind"), required())),
            Some(kind) if DEFAULT_KINDS.contains(&kind) => {}
            _ => errors.push((field("defaultKind"), "validation.in".to_owned())),
        }

        match column.get("default") {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) if text.chars().count() > 1000 => {
                errors.push((
                    field("default"),
                    message("validation.max.string", json!({ "max": 1000 })),
                ));
            }
            Some(Value::String(_)) => {}
            Some(_) => errors.push((field("default"), "validation.string".to_owned())),
        }

        if default_kind == Some("expression") && is_blank(column.get("default")) {
            errors.push((field("default"), "requests.design.default_expression".to_owned()));
        }

        let options = check_strings(errors, &field("options"), column.get("options"), None);

        if kind == Some("enum") && options.is_empty() {
            errors.push((field("options"), "requests.design.options".to_owned()));
        }

        for (position, option) in options.iter().enumerate() {
            if option.chars().count() > 255 {
                errors.push((
                    format!("columns.{index}.options.{position}"),
                    message("validation.max.string", json!({ "max": 255 })),
                ));
            }
        }
    }

    columns
}

fn check_primary_key(errors: &mut Errors, value: Option<&Value>, names: &[String]) {
    let columns = check_strings(errors, "primaryKey", value, Some(names));
    let mut seen = HashSet::new();

    for (index, column) in columns.iter().enumerate() {
        if !seen.insert(column) {
            errors.push((format!("primaryKey.{index}"), "validation.distinct".to_owned()));
        }
    }
}

/// An optional name of at most 64 characters.
fn check_optional_name(errors: &mut Errors, field: String, value: Option<&Value>) {
    match value {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) if text.chars().count() > 64 => {
            errors.push((field, message("validation.max.string", json!({ "max": 64 }))));
        }
        Some(Value::String(_)) => {}
        Some(_) => errors.push((field, "validation.string".to_owned())),
    }
}

fn check_indexes(errors: &mut Errors, value: Option<&Value>, names: &[String]) {
    for (index, item) in objects(errors, "indexes", value) {
        let field = |name: &str| format!("indexes.{index}.{name}");

        check_optional_name(errors, field("name"), item.get("name"));

        if is_blank(item.get("columns")) {
            errors.push((field("columns"), required()));
        } else {
            check_strings(errors, &field("columns"), item.get("columns"), Some(names));
        }

        check_boolean(errors, field("unique"), item.get("unique"));
    }
}

fn check_foreign_keys(errors: &mut Errors, value: Option<&Value>, names: &[String]) {
    for (index, item) in objects(errors, "foreignKeys", value) {
        let field = |name: &str| format!("foreignKeys.{index}.{name}");

        check_optional_name(errors, field("name"), item.get("name"));

        if is_blank(item.get("columns")) {
            errors.push((field("columns"), required()));
        } else {
            check_strings(errors, &field("columns"), item.get("columns"), Some(names));
        }

        match item.get("referencesTable") {
            value if is_blank(value) => errors.push((field("referencesTable"), required())),
            Some(Value::String(_)) => {}
            _ => errors.push((field("referencesTable"), "validation.string".to_owned())),
        }

        if is_blank(item.get("referencesColumns")) {
            errors.push((field("referencesColumns"), required()));
        } else {
            check_strings(errors, &field("referencesColumns"), item.get("referencesColumns"), None);
        }

        for action in ["onDelete", "onUpdate"] {
            match item.get(action) {
                None | Some(Value::Null) => {}
                Some(Value::String(text)) if FOREIGN_KEY_ACTIONS.contains(&text.as_str()) => {}
                Some(_) => errors.push((field(action), "validation.in".to_owned())),
            }
        }
    }
}

/// The objects of a list, by position: the items that are not objects are refused.
fn objects<'a>(errors: &mut Errors, field: &str, value: Option<&'a Value>) -> Vec<(usize, &'a Map<String, Value>)> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| match item.as_object() {
                Some(object) => Some((index, object)),
                None => {
                    errors.push((format!("{field}.{index}"), "validation.array".to_owned()));

                    None
                }
            })
            .collect(),
        Some(_) => {
            errors.push((field.to_owned(), "validation.array".to_owned()));

            Vec::new()
        }
    }
}

/// The checks that span several fields.
fn check_spanning(
    errors: &mut Errors,
    columns: &[&Map<String, Value>],
    primary_key: Option<&Value>,
    foreign_keys: Option<&Value>,
) {
    let flag = |column: &Map<String, Value>, name: &str| column.get(name).and_then(Value::as_bool).unwrap_or(false);
    let auto_increment: Vec<(usize, &&Map<String, Value>)> = columns
        .iter()
        .enumerate()
        .filter(|(_, column)| flag(column, "autoIncrement"))
        .collect();

    if auto_increment.len() > 1 {
        errors.push(("columns".to_owned(), "requests.design.single_auto_increment".to_owned()));
    }

    let primary_key: Vec<&str> = primary_key
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    for (index, column) in &auto_increment {
        let kind = column.get("type").and_then(Value::as_str).unwrap_or_default();

        if !catalog::is_integer(kind) {
            errors.push((
                format!("columns.{index}.autoIncrement"),
                "requests.design.integer_auto_increment".to_owned(),
            ));
        }

        let name = column.get("name").and_then(Value::as_str);

        if primary_key.iter().any(|key| Some(*key) != name) {
            errors.push(("primaryKey".to_owned(), "requests.design.auto_increment_key".to_owned()));
        }
    }

    if let Some(foreign_keys) = foreign_keys.and_then(Value::as_array) {
        for (index, foreign_key) in foreign_keys.iter().enumerate() {
            let count = |name: &str| foreign_key.get(name).and_then(Value::as_array).map_or(0, Vec::len);

            if count("columns") != count("referencesColumns") {
                errors.push((
                    format!("foreignKeys.{index}.referencesColumns"),
                    "requests.design.referenced_columns".to_owned(),
                ));
            }
        }
    }

    for (index, column) in columns.iter().enumerate() {
        let custom = column.get("type").and_then(Value::as_str) == Some(catalog::CUSTOM);
        let new = column.get("original").and_then(Value::as_str).is_none();

        if custom && (new || flag(column, "changed")) {
            errors.push((format!("columns.{index}.type"), "requests.design.type".to_owned()));
        }
    }
}

/// The design of the checked values.
fn normalize(input: &Map<String, Value>) -> TableDesign {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    let filled = |value: Option<&Value>| text(value).filter(|text| !text.is_empty());
    let strings = |value: Option<&Value>| -> Vec<String> {
        value
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let flag = |value: Option<&Value>| value.and_then(Value::as_bool).unwrap_or(false);
    let number = |value: Option<&Value>| value.and_then(Value::as_u64);
    let list = |name: &str| -> Vec<&Map<String, Value>> {
        input
            .get(name)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_object).collect())
            .unwrap_or_default()
    };
    let action = |value: Option<&Value>| text(value).filter(|action| FOREIGN_KEY_ACTIONS.contains(&action.as_str()));

    TableDesign {
        name: text(input.get("name")).unwrap_or_default(),
        columns: list("columns")
            .into_iter()
            .map(|column| ColumnDesign {
                original: text(column.get("original")),
                changed: flag(column.get("changed")),
                name: text(column.get("name")).unwrap_or_default(),
                kind: text(column.get("type")).unwrap_or_default(),
                length: number(column.get("length")).and_then(|value| u32::try_from(value).ok()),
                precision: number(column.get("precision")).and_then(|value| u8::try_from(value).ok()),
                scale: number(column.get("scale")).and_then(|value| u8::try_from(value).ok()),
                unsigned: flag(column.get("unsigned")),
                nullable: flag(column.get("nullable")),
                default_kind: column
                    .get("defaultKind")
                    .cloned()
                    .and_then(|kind| serde_json::from_value(kind).ok())
                    .unwrap_or(DefaultKind::None),
                default: text(column.get("default")),
                auto_increment: flag(column.get("autoIncrement")),
                options: strings(column.get("options")),
                db_type: None,
            })
            .collect(),
        primary_key: strings(input.get("primaryKey")),
        primary_key_name: None,
        indexes: list("indexes")
            .into_iter()
            .map(|index| IndexDesign {
                original: text(index.get("original")),
                name: filled(index.get("name")),
                columns: strings(index.get("columns")),
                unique: flag(index.get("unique")),
            })
            .collect(),
        foreign_keys: list("foreignKeys")
            .into_iter()
            .map(|foreign_key| ForeignKeyDesign {
                original: text(foreign_key.get("original")),
                name: filled(foreign_key.get("name")),
                columns: strings(foreign_key.get("columns")),
                references_table: text(foreign_key.get("referencesTable")).unwrap_or_default(),
                references_columns: strings(foreign_key.get("referencesColumns")),
                on_delete: action(foreign_key.get("onDelete")),
                on_update: action(foreign_key.get("onUpdate")),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, kind: &str) -> Value {
        json!({ "original": null, "name": name, "type": kind, "defaultKind": "none" })
    }

    fn fields(input: Value, table: Option<&str>) -> Vec<String> {
        validate(&input, table)
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|(field, _)| field)
            .collect()
    }

    #[test]
    fn a_valid_design_is_normalized() {
        let design = validate(
            &json!({
                "name": "orders",
                "columns": [
                    { "original": null, "name": "id", "type": "bigInteger", "defaultKind": "none", "autoIncrement": true },
                    { "original": null, "name": "status", "type": "enum", "defaultKind": "value", "default": "new", "options": ["new", "paid"] },
                ],
                "primaryKey": ["id"],
                "indexes": [{ "original": null, "name": "", "columns": ["status"], "unique": false }],
                "foreignKeys": [],
            }),
            None,
        )
        .expect("the design is valid");

        assert_eq!(design.name, "orders");
        assert_eq!(design.columns[1].options, ["new", "paid"]);
        assert_eq!(design.columns[1].default_kind, DefaultKind::Value);
        assert_eq!(design.indexes[0].name, None);
        assert!(design.primary_key_is_auto_increment());
    }

    #[test]
    fn the_rules_of_the_designer_are_kept() {
        assert_eq!(fields(json!({ "name": "orders", "columns": [] }), None), ["columns"]);
        assert_eq!(
            fields(
                json!({ "name": "1 bad", "columns": [column("id", "integer"), column("ID", "integer")] }),
                None
            ),
            ["name", "columns.1.name"]
        );
        // A name the table already has is kept as it is.
        assert!(
            fields(
                json!({ "name": "my table", "columns": [column("id", "integer")] }),
                Some("my table")
            )
            .is_empty()
        );
        assert_eq!(
            fields(
                json!({
                    "name": "t",
                    "columns": [
                        { "original": null, "name": "a", "type": "string", "defaultKind": "none", "autoIncrement": true },
                        { "original": null, "name": "b", "type": "decimal", "defaultKind": "expression", "precision": 5, "scale": 6 },
                        column("c", "enum"),
                        column("d", "custom"),
                    ],
                    "primaryKey": ["b"],
                    "foreignKeys": [{ "columns": ["a"], "referencesTable": "x", "referencesColumns": ["id", "other"] }],
                }),
                None,
            ),
            [
                "columns.1.scale",
                "columns.1.default",
                "columns.2.options",
                "columns.0.autoIncrement",
                "primaryKey",
                "foreignKeys.0.referencesColumns",
                "columns.3.type",
            ]
        );
        assert_eq!(
            fields(
                json!({ "name": "t", "columns": [column("id", "integer")], "indexes": [{ "columns": ["missing"] }] }),
                None
            ),
            ["indexes.0.columns.0"]
        );
    }
}
