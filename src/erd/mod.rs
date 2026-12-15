//! The ERD tab of a project: the structure of its database as the diagram draws it, the places of the tables the user
//! moved, its export as text, and the problems the doctor finds in it. The shapes are those of the export of Truss,
//! which opendb used.

pub mod assistant;
pub mod doctor;
pub mod export;
pub mod layout;

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::cloning::schema::{ColumnDefault, ColumnSchema, DatabaseSchema, Kind, TableSchema};

/// A table as the diagram, the export and the doctor read it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SchemaTable {
    pub name: String,
    pub columns: Vec<SchemaColumn>,
    pub primary_key: Vec<String>,
    pub indexes: Vec<SchemaIndex>,
    pub foreign_keys: Vec<SchemaForeignKey>,
    /// The comment the database keeps on the table, read only by the export.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SchemaColumn {
    pub name: String,
    /// The type as the engine declares it, like `character varying(80)` or `bigint unsigned`.
    #[serde(rename = "type")]
    pub kind: String,
    pub nullable: bool,
    /// The default as SQL writes it: a text between quotes, a number, a keyword or an expression.
    pub default: Option<String>,
    /// The comment the database keeps on the column, read only by the export.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SchemaIndex {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SchemaForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub references_table: String,
    pub references_columns: Vec<String>,
    /// In lower case, like `cascade` or `no action`.
    pub on_update: String,
    pub on_delete: String,
}

/// The tables of the database but the hidden ones, in the order of their names, without the foreign keys that
/// reference a hidden table: they could not be followed. The foreign keys are ordered by their columns, the indexes
/// by their names, so that an export does not change while the structure does not.
pub fn tables(schema: &DatabaseSchema, hidden: &[String]) -> Vec<SchemaTable> {
    let is_hidden = |name: &str| hidden.iter().any(|table| table.eq_ignore_ascii_case(name));
    let mut tables: Vec<SchemaTable> = schema
        .tables
        .iter()
        .filter(|table| !is_hidden(&table.name))
        .map(|table| {
            let mut table = schema_table(table);

            table
                .foreign_keys
                .retain(|foreign_key| !is_hidden(&foreign_key.references_table));

            table
        })
        .collect();

    tables.sort_by(|a, b| a.name.cmp(&b.name));

    tables
}

fn schema_table(table: &TableSchema) -> SchemaTable {
    let mut indexes: Vec<SchemaIndex> = table
        .indexes
        .iter()
        .map(|index| SchemaIndex {
            name: index.name.clone(),
            columns: index.columns.iter().chain(&index.expressions).cloned().collect(),
            unique: index.unique,
        })
        .collect();
    let mut foreign_keys: Vec<SchemaForeignKey> = table
        .foreign_keys
        .iter()
        .map(|key| SchemaForeignKey {
            name: key.name.clone(),
            columns: key.columns.clone(),
            references_table: key.referenced_table.clone(),
            references_columns: key.referenced_columns.clone(),
            on_update: action(key.on_update.as_deref()),
            on_delete: action(key.on_delete.as_deref()),
        })
        .collect();

    indexes.sort_by(|a, b| a.name.cmp(&b.name));
    foreign_keys.sort_by_cached_key(|key| key.columns.join(","));

    SchemaTable {
        name: table.name.clone(),
        columns: table
            .columns
            .iter()
            .map(|column| SchemaColumn {
                name: column.name.clone(),
                kind: column.native.clone(),
                nullable: column.nullable,
                default: default_sql(column),
                annotation: None,
            })
            .collect(),
        primary_key: table.primary_key.clone(),
        indexes,
        foreign_keys,
        annotation: None,
    }
}

fn action(rule: Option<&str>) -> String {
    rule.map_or_else(|| "no action".to_owned(), str::to_lowercase)
}

/// The default of a column as SQL writes it. A text is quoted, its quotes doubled, like the engines report it.
fn default_sql(column: &ColumnSchema) -> Option<String> {
    column.default.as_ref().map(|default| match default {
        ColumnDefault::Null => "NULL".to_owned(),
        ColumnDefault::Text(text) => format!("'{}'", text.replace('\'', "''")),
        ColumnDefault::Number(number) => number.clone(),
        ColumnDefault::Bool(value) if column.kind == Kind::Boolean => value.to_string(),
        ColumnDefault::Bool(value) => u8::from(*value).to_string(),
        ColumnDefault::CurrentTimestamp => "CURRENT_TIMESTAMP".to_owned(),
        ColumnDefault::Expression(expression) => expression.clone(),
    })
}

/// The table with the tables linked to it by a foreign key, in both directions, out to `depth` links, in the order
/// of the given tables. A foreign key of a table to itself links nothing. None when the table is not among them.
pub fn focus(tables: &[SchemaTable], root: &str, depth: usize) -> Option<Vec<SchemaTable>> {
    if !tables.iter().any(|table| table.name == root) {
        return None;
    }

    let mut neighbours: HashMap<&str, HashSet<&str>> = tables
        .iter()
        .map(|table| (table.name.as_str(), HashSet::new()))
        .collect();

    for table in tables {
        for key in &table.foreign_keys {
            let target = key.references_table.as_str();

            if target != table.name && neighbours.contains_key(target) {
                neighbours.entry(table.name.as_str()).or_default().insert(target);
                neighbours.entry(target).or_default().insert(table.name.as_str());
            }
        }
    }

    let mut visited: HashSet<&str> = HashSet::from([root]);
    let mut frontier = vec![root];

    for _ in 0..depth {
        let mut next = Vec::new();

        for name in frontier {
            for &adjacent in neighbours.get(name).into_iter().flatten() {
                if visited.insert(adjacent) {
                    next.push(adjacent);
                }
            }
        }

        if next.is_empty() {
            break;
        }

        frontier = next;
    }

    Some(
        tables
            .iter()
            .filter(|table| visited.contains(table.name.as_str()))
            .cloned()
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str, references: &[&str]) -> SchemaTable {
        SchemaTable {
            name: name.to_owned(),
            columns: Vec::new(),
            primary_key: vec!["id".to_owned()],
            indexes: Vec::new(),
            foreign_keys: references
                .iter()
                .map(|target| SchemaForeignKey {
                    name: format!("{name}_{target}_foreign"),
                    columns: vec![format!("{target}_id")],
                    references_table: (*target).to_owned(),
                    references_columns: vec!["id".to_owned()],
                    on_update: "no action".to_owned(),
                    on_delete: "cascade".to_owned(),
                })
                .collect(),
            annotation: None,
        }
    }

    fn names(tables: &[SchemaTable]) -> Vec<&str> {
        tables.iter().map(|table| table.name.as_str()).collect()
    }

    #[test]
    fn the_focus_follows_the_foreign_keys_in_both_directions() {
        let tables = vec![
            table("authors", &[]),
            table("books", &["authors", "publishers"]),
            table("loans", &["books", "loans"]),
            table("publishers", &[]),
            table("tags", &[]),
        ];

        assert_eq!(names(&focus(&tables, "authors", 1).unwrap()), ["authors", "books"]);
        assert_eq!(
            names(&focus(&tables, "authors", 2).unwrap()),
            ["authors", "books", "loans", "publishers"]
        );
        assert_eq!(names(&focus(&tables, "tags", 1).unwrap()), ["tags"]);
        assert!(focus(&tables, "missing", 1).is_none());
    }
}
