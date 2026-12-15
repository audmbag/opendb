//! The structure of the database written as text, downloaded from the ERD tab: DBML, Mermaid, Markdown or JSON, as
//! the export of Truss wrote them in opendb.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use super::SchemaTable;
use super::layout::pretty;
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::statement;
use crate::cloning::connection::Database;
use crate::cloning::schema::Family;

/// A text format of the export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Dbml,
    Mermaid,
    Markdown,
    Json,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Dbml => "dbml",
            Self::Mermaid => "mmd",
            Self::Markdown => "md",
            Self::Json => "json",
        }
    }

    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Markdown => "text/markdown",
            Self::Json => "application/json",
            Self::Dbml | Self::Mermaid => "text/plain",
        }
    }
}

/// The comments the database keeps on the tables and their columns, keyed by `table` and `table.column`. SQLite
/// keeps none.
pub async fn comments(database: &mut Database) -> Result<HashMap<String, String>, String> {
    let sql = match database.family() {
        Family::Sqlite => return Ok(HashMap::new()),
        Family::Mysql => {
            "select table_name as name, null as `column`, table_comment as comment from information_schema.tables \
             where table_schema = database() and table_type = 'BASE TABLE' and table_comment <> '' \
             union all select table_name, column_name, column_comment from information_schema.columns \
             where table_schema = database() and column_comment <> ''"
        }
        Family::Postgres => {
            "select c.relname as name, a.attname as column, d.description as comment from pg_description d \
             join pg_class c on c.oid = d.objoid and d.classoid = 'pg_class'::regclass \
             join pg_namespace n on n.oid = c.relnamespace \
             left join pg_attribute a on a.attrelid = c.oid and a.attnum = d.objsubid \
             where c.relkind in ('r', 'p') and n.nspname = any(current_schemas(false)) \
             and (d.objsubid = 0 or a.attnum is not null) and d.description <> ''"
        }
    };
    let query = BoundQuery::new(sql, None)?;
    let rows = statement::read_only(database, &query, 100_000).await?.rows;

    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let name = row.get("name")?.as_str()?;
            let comment = row.get("comment")?.as_str()?.trim();
            let key = match row.get("column") {
                Some(Value::String(column)) => format!("{name}.{column}"),
                _ => name.to_owned(),
            };

            (!comment.is_empty()).then(|| (key, comment.to_owned()))
        })
        .collect())
}

/// The tables with the comments of the database on them and on their columns.
pub fn annotate(tables: &mut [SchemaTable], comments: &HashMap<String, String>) {
    for table in tables {
        table.annotation = comments.get(&table.name).cloned();

        for column in &mut table.columns {
            column.annotation = comments.get(&format!("{}.{}", table.name, column.name)).cloned();
        }
    }
}

/// The tables written in the format, ending with a single new line.
pub fn render(format: Format, tables: &[SchemaTable]) -> String {
    let text = match format {
        Format::Dbml => dbml(tables),
        Format::Mermaid => mermaid(tables),
        Format::Markdown => markdown(tables),
        Format::Json => pretty(&tables),
    };

    format!("{}\n", text.trim_end_matches('\n'))
}

// DBML

static PLAIN_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_]+$").expect("the pattern is valid"));
static NAME_UNSAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new("[\"\r\n]").expect("the pattern is valid"));
static TYPE_NEEDS_QUOTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\s,"']"#).expect("the pattern is valid"));
static STRING_LITERAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)^'((?:[^']|'')*)'(?:::[a-z_][\w ."\[\]]*)?$"#).expect("the pattern is valid"));
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?\d+(\.\d+)?$").expect("the pattern is valid"));
static KEYWORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(true|false|null)$").expect("the pattern is valid"));
static LINE_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\n\s*").expect("the pattern is valid"));
static CURRENT_TIMESTAMP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^current_timestamp").expect("the pattern is valid"));

fn dbml(tables: &[SchemaTable]) -> String {
    let blocks = tables.iter().map(dbml_table);
    let refs = dbml_refs(tables);

    blocks.chain(refs).collect::<Vec<_>>().join("\n\n") + "\n"
}

fn dbml_table(table: &SchemaTable) -> String {
    let mut lines = vec![format!("Table {} {{", dbml_name(&table.name))];

    lines.extend(table.columns.iter().map(|column| {
        let sole_key = table.primary_key.len() == 1 && table.primary_key[0] == column.name;
        let mut settings = Vec::new();

        // A sole primary key is not null already.
        if sole_key {
            settings.push("pk".to_owned());
        } else if !column.nullable {
            settings.push("not null".to_owned());
        }

        if let Some(default) = &column.default {
            settings.push(format!("default: {}", dbml_default(default)));
        }

        if let Some(annotation) = &column.annotation {
            settings.push(format!("note: {}", dbml_note(annotation)));
        }

        let settings = if settings.is_empty() {
            String::new()
        } else {
            format!(" [{}]", settings.join(", "))
        };

        format!("  {} {}{settings}", dbml_name(&column.name), dbml_type(&column.kind))
    }));

    let mut indexes = Vec::new();

    // A composite primary key is written among the indexes, not on a column.
    if table.primary_key.len() > 1 {
        indexes.push(format!("    {} [pk]", dbml_columns(&table.primary_key)));
    }

    for index in table.indexes.iter().filter(|index| !index.columns.is_empty()) {
        indexes.push(format!(
            "    {}{}",
            dbml_columns(&index.columns),
            if index.unique { " [unique]" } else { "" }
        ));
    }

    if !indexes.is_empty() {
        lines.push(String::new());
        lines.push("  indexes {".to_owned());
        lines.extend(indexes);
        lines.push("  }".to_owned());
    }

    if let Some(annotation) = &table.annotation {
        lines.push(format!("  Note: {}", dbml_note(annotation)));
    }

    lines.push("}".to_owned());

    lines.join("\n")
}

/// A note between single quotes, on one line, which neither a quote nor a backslash can end.
fn dbml_note(note: &str) -> String {
    let flat = LINE_BREAK.replace_all(note.trim(), " ");

    format!("'{}'", flat.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn dbml_name(name: &str) -> String {
    if PLAIN_NAME.is_match(name) {
        return name.to_owned();
    }

    format!("\"{}\"", NAME_UNSAFE.replace_all(name, "_"))
}

fn dbml_columns(columns: &[String]) -> String {
    let names: Vec<String> = columns.iter().map(|column| dbml_name(column)).collect();

    if names.len() > 1 {
        format!("({})", names.join(", "))
    } else {
        names.concat()
    }
}

fn dbml_type(kind: &str) -> String {
    if TYPE_NEEDS_QUOTES.is_match(kind) {
        format!("\"{}\"", kind.replace('"', "\\\""))
    } else {
        kind.to_owned()
    }
}

fn dbml_default(value: &str) -> String {
    // The engines report a text as an SQL literal, quotes doubled inside and, on PostgreSQL, a cast after it.
    if let Some(literal) = STRING_LITERAL.captures(value) {
        return format!("'{}'", literal[1].replace("''", "'").replace('\'', "\\'"));
    }

    if NUMBER.is_match(value) {
        return value.to_owned();
    }

    if KEYWORD.is_match(value) {
        return value.to_lowercase();
    }

    if CURRENT_TIMESTAMP.is_match(value) || value.contains('(') {
        return format!("`{value}`");
    }

    format!("'{}'", value.replace('\'', "\\'"))
}

fn dbml_refs(tables: &[SchemaTable]) -> Vec<String> {
    let present: HashSet<&str> = tables.iter().map(|table| table.name.as_str()).collect();

    tables
        .iter()
        .flat_map(|table| {
            table
                .foreign_keys
                .iter()
                .filter(|key| present.contains(key.references_table.as_str()))
                .map(|key| {
                    format!(
                        "Ref: {}.{} > {}.{}",
                        dbml_name(&table.name),
                        dbml_columns(&key.columns),
                        dbml_name(&key.references_table),
                        dbml_columns(&key.references_columns)
                    )
                })
        })
        .collect()
}

// Markdown

fn markdown(tables: &[SchemaTable]) -> String {
    let sections = tables.iter().map(markdown_table);

    std::iter::once("# Data dictionary".to_owned())
        .chain(sections)
        .collect::<Vec<_>>()
        .join("\n\n")
        + "\n"
}

fn markdown_table(table: &SchemaTable) -> String {
    let foreign_columns: HashSet<&str> = table
        .foreign_keys
        .iter()
        .flat_map(|key| key.columns.iter().map(String::as_str))
        .collect();
    // The Description column appears only when a column of the table has a comment.
    let described = table.columns.iter().any(|column| column.annotation.is_some());
    let mut lines = vec![format!("## {}", table.name)];

    if let Some(annotation) = &table.annotation {
        lines.push(String::new());
        lines.push(format!(
            "> {}",
            annotation.split_whitespace().collect::<Vec<_>>().join(" ")
        ));
    }

    lines.extend([
        String::new(),
        format!(
            "| Column | Type | Null | Default | Key |{}",
            if described { " Description |" } else { "" }
        ),
        format!(
            "| --- | --- | --- | --- | --- |{}",
            if described { " --- |" } else { "" }
        ),
    ]);

    for column in &table.columns {
        let keys: Vec<&str> = [
            table.primary_key.contains(&column.name).then_some("PK"),
            foreign_columns.contains(column.name.as_str()).then_some("FK"),
        ]
        .into_iter()
        .flatten()
        .collect();

        let mut row = format!(
            "| {} | {} | {} | {} | {} |",
            cell(&column.name),
            cell(&column.kind),
            if column.nullable { "yes" } else { "no" },
            cell(column.default.as_deref().unwrap_or_default()),
            keys.join(", ")
        );

        if described {
            row.push_str(&format!(
                " {} |",
                cell(column.annotation.as_deref().unwrap_or_default())
            ));
        }

        lines.push(row);
    }

    if !table.indexes.is_empty() {
        let indexes: Vec<String> = table
            .indexes
            .iter()
            .map(|index| {
                format!(
                    "{} ({}){}",
                    index.name.trim(),
                    index.columns.join(", "),
                    if index.unique { " UNIQUE" } else { "" }
                )
                .trim_start()
                .to_owned()
            })
            .collect();

        lines.push(String::new());
        lines.push(format!("Indexes: {}", indexes.join("; ")));
    }

    if !table.foreign_keys.is_empty() {
        let keys: Vec<String> = table
            .foreign_keys
            .iter()
            .map(|key| {
                let mut line = format!(
                    "{} -> {}.{}",
                    key.columns.join(", "),
                    key.references_table,
                    key.references_columns.join(", ")
                );
                let actions: Vec<String> = [("on delete", &key.on_delete), ("on update", &key.on_update)]
                    .into_iter()
                    .filter(|(_, action)| !action.is_empty())
                    .map(|(name, action)| format!("{name}: {action}"))
                    .collect();

                if !actions.is_empty() {
                    line.push_str(&format!(" ({})", actions.join(", ")));
                }

                line
            })
            .collect();

        lines.push(String::new());
        lines.push(format!("Foreign keys: {}", keys.join("; ")));
    }

    lines.join("\n")
}

fn cell(value: &str) -> String {
    value.replace('|', "\\|").replace('\n', " ")
}

// Mermaid. Its ER lexer refuses some names SQL allows (a leading digit, `pk`, `$`, a space, a table named `style`),
// and one refused name fails the whole diagram: a name is rewritten only when Mermaid would refuse it. The patterns
// are those of Truss, whose look-arounds are written by hand here.

/// JavaScript's `\s`, which the lexer of Mermaid runs.
const SPACE: &str = r"\t\n\x{0B}\f\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";
const ATTRIBUTE_CLASS: &str = r"A-Za-z0-9\-_\[\]().,*\x{B5}\x{C0}-\x{10FFFF}";
const ATTRIBUTE_START: &str = r"*A-Za-z_\x{B5}\x{C0}-\x{10FFFF}";

static STARTS_WITH_SPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^[{SPACE}]")).expect("the pattern is valid"));
static SAFE_ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^[{ATTRIBUTE_START}][{ATTRIBUTE_CLASS}]*$")).expect("the pattern is valid"));
static GENERIC_TYPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^[^{SPACE}]*~[^\n\r\x{{2028}}\x{{2029}}]*~[^{SPACE}]*$")).unwrap());
static ATTRIBUTE_UNSAFE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("[^{ATTRIBUTE_CLASS}]|[{SPACE}]")).expect("the pattern is valid"));
static ATTRIBUTE_FIRST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^[{ATTRIBUTE_START}]")).expect("the pattern is valid"));
static SAFE_TABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[^\x00-\x7F]|[A-Za-z0-9_\-*.])+$").expect("the pattern is valid"));
static DIRECTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("direction[{SPACE}]+(?:tb|bt|rl|lr)")).expect("the pattern is valid"));
static WHOLE_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]+(?:\.[0-9]+)?$").expect("the pattern is valid"));
static TABLE_UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"[^A-Za-z0-9_\-*.\x{{80}}-\x{{10FFFF}}]|[{SPACE}]")).expect("the pattern is valid")
});
static NEW_LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\r\n]+").expect("the pattern is valid"));
static DIRECTION_I: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("(?i)(d)(i)(rection[{SPACE}]+(?:TB|BT|RL|LR))")).expect("the pattern is valid")
});
static ENUM_OR_SET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i-u)^\s*(enum|set)\b").expect("the pattern is valid"));
static NOT_ALPHANUMERIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^A-Za-z0-9]+").expect("the pattern is valid"));

fn mermaid(tables: &[SchemaTable]) -> String {
    let names: Vec<&str> = tables.iter().map(|table| table.name.as_str()).collect();
    let ids = table_ids(&names);
    let mut lines = vec!["erDiagram".to_owned()];

    lines.extend(
        tables
            .iter()
            .map(|table| entity_block(table, &ids[table.name.as_str()])),
    );

    // A relationship is written only when both of its tables are: an export never draws a table it lacks.
    for table in tables {
        for key in &table.foreign_keys {
            let Some(target) = ids.get(key.references_table.as_str()) else {
                continue;
            };

            // A table referencing itself gets a note on its column, rather than a loop.
            if key.references_table == table.name {
                continue;
            }

            let name = if key.name.is_empty() {
                key.columns.join("_")
            } else {
                key.name.clone()
            };

            lines.push(format!(
                "  {target} ||--o{{ {} : \"{}\"",
                ids[table.name.as_str()],
                label(&name)
            ));
        }
    }

    lines.join("\n")
}

fn entity_block(table: &SchemaTable, id: &str) -> String {
    let foreign_columns: HashSet<&str> = table
        .foreign_keys
        .iter()
        .flat_map(|key| key.columns.iter().map(String::as_str))
        .collect();
    let self_columns: HashSet<&str> = table
        .foreign_keys
        .iter()
        .filter(|key| key.references_table == table.name)
        .flat_map(|key| key.columns.iter().map(String::as_str))
        .collect();
    let head = if id == table.name {
        id.to_owned()
    } else {
        format!("{id}[\"{}\"]", text(&table.name))
    };
    let mut lines = vec![format!("  {head} {{")];

    for column in &table.columns {
        let badges: Vec<&str> = [
            table.primary_key.contains(&column.name).then_some("PK"),
            foreign_columns.contains(column.name.as_str()).then_some("FK"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let name = column_name(&column.name);
        // The real name goes in the comment of a rewritten one, beside the note of a reference to its own table.
        let comments: Vec<String> = [
            (name != column.name).then(|| text(&column.name)),
            self_columns
                .contains(column.name.as_str())
                .then(|| "self-ref".to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let badge = if badges.is_empty() {
            String::new()
        } else {
            format!(" {}", badges.join(", "))
        };
        let note = if comments.is_empty() {
            String::new()
        } else {
            format!(" \"{}\"", comments.join(", "))
        };

        lines.push(
            format!("    {} {name}{badge}{note}", mermaid_type(&column.kind))
                .trim_end()
                .to_owned(),
        );
    }

    lines.push("  }".to_owned());

    lines.join("\n")
}

/// A name starting with the keyword `PK`, `FK` or `UK`, whatever its case, when no letter, digit or `_` follows it.
fn starts_with_key_keyword(name: &str) -> bool {
    let mut chars = name.chars();

    matches!(chars.next(), Some('P' | 'p' | 'F' | 'f' | 'U' | 'u'))
        && matches!(chars.next(), Some('K' | 'k'))
        && !chars
            .next()
            .is_some_and(|next| next.is_ascii_alphanumeric() || next == '_')
}

/// A table name, in lower case, that starts with a keyword of the lexer.
fn starts_with_entity_keyword(lower: &str) -> bool {
    let word_ends = |keyword: &str| {
        lower.strip_prefix(keyword).is_some_and(|rest| {
            !rest
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_lowercase() || next.is_ascii_digit() || next == '_')
        })
    };

    ["erdiagram", "classdef", "class", "style", "one", "many", "to"]
        .into_iter()
        .any(word_ends)
        || ["u.", "u-", "..", ".-", "--", "-."]
            .into_iter()
            .any(|prefix| lower.starts_with(prefix))
}

fn is_safe_column(name: &str) -> bool {
    if STARTS_WITH_SPACE.is_match(name) || starts_with_key_keyword(name) {
        return false;
    }

    SAFE_ATTRIBUTE.is_match(name) || GENERIC_TYPE.is_match(name)
}

fn is_safe_table(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();

    if !SAFE_TABLE.is_match(name)
        || STARTS_WITH_SPACE.is_match(name)
        || starts_with_entity_keyword(&lower)
        || DIRECTION.is_match(&lower)
    {
        return false;
    }

    // A leading digit reads as a cardinality or a number: only a whole number is a name.
    !name.starts_with(|first: char| first.is_ascii_digit()) || WHOLE_NUMBER.is_match(name)
}

fn column_name(name: &str) -> String {
    if is_safe_column(name) {
        return name.to_owned();
    }

    let mut token = ATTRIBUTE_UNSAFE.replace_all(name, "_").into_owned();

    if !ATTRIBUTE_FIRST.is_match(&token) {
        token.insert(0, '_');
    }

    if starts_with_key_keyword(&token) {
        token.insert(0, '_');
    }

    token
}

fn table_ids<'a>(names: &[&'a str]) -> HashMap<&'a str, String> {
    let mut taken: HashSet<String> = names
        .iter()
        .filter(|name| is_safe_table(name))
        .map(|name| (*name).to_owned())
        .collect();
    let mut ids = HashMap::new();

    for &name in names {
        if taken.contains(name) {
            ids.insert(name, name.to_owned());

            continue;
        }

        let base = format!("t_{}", TABLE_UNSAFE.replace_all(name, "_"));
        let mut id = base.clone();
        let mut number = 2;

        while taken.contains(&id) {
            id = format!("{base}_{number}");
            number += 1;
        }

        taken.insert(id.clone());
        ids.insert(name, id);
    }

    ids
}

fn label(text: &str) -> String {
    let text = NEW_LINES.replace_all(text, " ").replace('"', "#34;");

    DIRECTION_I
        .replace_all(&text, |captures: &regex::Captures| {
            let letter = captures[2].chars().next().map_or(0, u32::from);

            format!("{}#{letter};{}", &captures[1], &captures[3])
        })
        .into_owned()
}

/// The text of a quoted name or comment, its quotes, percent signs, backslashes, tildes and entity-like `#` escaped.
fn text(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut escaped = String::with_capacity(value.len());

    for (position, &letter) in chars.iter().enumerate() {
        let entity_like = letter == '#' && {
            let rest = &chars[position + 1..];
            let word = rest
                .iter()
                .take_while(|next| next.is_ascii_alphanumeric() || **next == '_')
                .count();

            word > 0 && rest.get(word) == Some(&';')
        };

        if matches!(letter, '"' | '%' | '\\' | '~') || entity_like {
            escaped.push_str(&format!("#{};", u32::from(letter)));
        } else {
            escaped.push(letter);
        }
    }

    label(&escaped)
}

fn mermaid_type(native: &str) -> String {
    let kind = ENUM_OR_SET
        .captures(native)
        .map_or_else(|| native.to_owned(), |captures| captures[1].to_owned());
    let kind = NOT_ALPHANUMERIC.replace_all(kind.trim(), "_");
    let kind = kind.trim_matches('_');

    if kind.is_empty() {
        "unknown".to_owned()
    } else {
        kind.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erd::{SchemaColumn, SchemaForeignKey, SchemaIndex};

    fn column(name: &str, kind: &str, nullable: bool, default: Option<&str>) -> SchemaColumn {
        SchemaColumn {
            name: name.to_owned(),
            kind: kind.to_owned(),
            nullable,
            default: default.map(str::to_owned),
            annotation: None,
        }
    }

    fn shop() -> Vec<SchemaTable> {
        vec![
            SchemaTable {
                name: "customers".to_owned(),
                columns: vec![
                    column("id", "integer", false, None),
                    column(
                        "name",
                        "character varying(80)",
                        false,
                        Some("'Ada''s'::character varying"),
                    ),
                    column("created_at", "timestamp", true, Some("CURRENT_TIMESTAMP")),
                ],
                primary_key: vec!["id".to_owned()],
                indexes: vec![SchemaIndex {
                    name: "customers_name_unique".to_owned(),
                    columns: vec!["name".to_owned()],
                    unique: true,
                }],
                foreign_keys: Vec::new(),
                annotation: None,
            },
            SchemaTable {
                name: "order lines".to_owned(),
                columns: vec![
                    column("order_id", "integer", false, None),
                    column("customer_id", "integer", false, None),
                    column("pk", "integer", false, Some("0")),
                ],
                primary_key: vec!["order_id".to_owned(), "customer_id".to_owned()],
                indexes: Vec::new(),
                foreign_keys: vec![SchemaForeignKey {
                    name: "lines_customer_foreign".to_owned(),
                    columns: vec!["customer_id".to_owned()],
                    references_table: "customers".to_owned(),
                    references_columns: vec!["id".to_owned()],
                    on_update: "no action".to_owned(),
                    on_delete: "cascade".to_owned(),
                }],
                annotation: None,
            },
        ]
    }

    #[test]
    fn dbml_writes_the_tables_their_keys_and_the_references() {
        assert_eq!(
            render(Format::Dbml, &shop()),
            "Table customers {\n  id integer [pk]\n  name \"character varying(80)\" [not null, default: 'Ada\\'s']\n  \
             created_at timestamp [default: `CURRENT_TIMESTAMP`]\n\n  indexes {\n    name [unique]\n  }\n}\n\n\
             Table \"order lines\" {\n  order_id integer [not null]\n  customer_id integer [not null]\n  pk integer [not null, default: 0]\n\n  \
             indexes {\n    (order_id, customer_id) [pk]\n  }\n}\n\nRef: \"order lines\".customer_id > customers.id\n"
        );
    }

    #[test]
    fn markdown_writes_a_data_dictionary() {
        let text = render(Format::Markdown, &shop());

        assert!(text.starts_with("# Data dictionary\n\n## customers\n\n| Column | Type | Null | Default | Key |\n"));
        assert!(text.contains("| id | integer | no |  | PK |\n"));
        assert!(text.contains("Indexes: customers_name_unique (name) UNIQUE\n"));
        assert!(
            text.ends_with("Foreign keys: customer_id -> customers.id (on delete: cascade, on update: no action)\n")
        );
    }

    #[test]
    fn mermaid_rewrites_only_the_names_its_lexer_refuses() {
        assert_eq!(
            render(Format::Mermaid, &shop()),
            "erDiagram\n  customers {\n    integer id PK\n    character_varying_80 name\n    timestamp created_at\n  }\n  \
             t_order_lines[\"order lines\"] {\n    integer order_id PK\n    integer customer_id PK, FK\n    integer _pk \"pk\"\n  }\n  \
             customers ||--o{ t_order_lines : \"lines_customer_foreign\"\n"
        );
        assert_eq!(column_name("pk_2"), "pk_2");
        assert_eq!(column_name("1st"), "_1st");
        assert!(!is_safe_table("style"));
        assert!(is_safe_table("styles"));
        assert!(!is_safe_table("2nd"));
        assert!(is_safe_table("2024"));
        assert_eq!(text("50% ~ #x; #"), "50#37; #126; #35;x; #");
        assert_eq!(label("go direction LR"), "go d#105;rection LR");
        assert_eq!(mermaid_type("enum('a','b')"), "enum");
        assert_eq!(mermaid_type("()"), "unknown");
    }

    #[test]
    fn json_keeps_the_shape_of_the_tables() {
        let text = render(Format::Json, &shop());

        assert!(text.starts_with("[\n    {\n        \"name\": \"customers\",\n        \"columns\": [\n            {\n                \"name\": \"id\",\n                \"type\": \"integer\","));
    }
}
