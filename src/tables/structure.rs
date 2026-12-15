//! The tables of the database as the schema describes them: the list of the page, the outline unfolded in it, and the
//! structure of the opened table.

use serde::Serialize;

use crate::cloning::schema::{
    ColumnDefault, ColumnSchema, DatabaseSchema, ForeignKeySchema, IndexSchema, Kind, TableSchema,
};

/// A table in the list of the page.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableSummary {
    pub name: String,
    pub columns: usize,
    pub has_primary_key: bool,
    pub foreign_keys: usize,
    pub agent_access_enabled: bool,
}

/// The columns, keys and indexes of a table, unfolded in the list before it is opened.
#[derive(Debug, Serialize)]
pub struct TableOutline {
    pub name: String,
    pub columns: Vec<OutlineColumn>,
    pub primary_key: Vec<String>,
    pub indexes: Vec<Index>,
    pub foreign_keys: Vec<ForeignKey>,
}

#[derive(Debug, Serialize)]
pub struct OutlineColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub native: String,
    pub nullable: bool,
    pub default: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Index {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

#[derive(Debug, Serialize)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub references_table: String,
    pub references_columns: Vec<String>,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
}

/// The table opened in the page: its columns with what the grid needs to show them, its keys and indexes, and the
/// foreign keys of the other tables pointing to it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableStructure {
    pub name: String,
    pub primary_key: Vec<String>,
    pub columns: Vec<Column>,
    pub indexes: Vec<Index>,
    pub foreign_keys: Vec<ForeignKey>,
    pub incoming_references: Vec<IncomingReference>,
}

#[derive(Debug, Serialize)]
pub struct Column {
    pub name: String,
    pub kind: &'static str,
    pub db_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub primary: bool,
    pub auto_increment: bool,
    pub generated: bool,
    pub editable: bool,
    pub max_length: Option<u32>,
    pub options: Option<Vec<String>>,
    pub unique: bool,
    pub references: Option<Reference>,
}

#[derive(Debug, Serialize)]
pub struct Reference {
    pub table: String,
    pub column: String,
}

#[derive(Debug, Serialize)]
pub struct IncomingReference {
    pub table: String,
    pub columns: Vec<String>,
    pub references_columns: Vec<String>,
}

/// The tables of the database, with whether the agent may read them.
pub fn summaries(schema: &DatabaseSchema, disabled_tables: &[String], out_of_reach: &[String]) -> Vec<TableSummary> {
    let mut summaries: Vec<TableSummary> = schema
        .tables
        .iter()
        .filter(|table| {
            !out_of_reach
                .iter()
                .any(|hidden| hidden.eq_ignore_ascii_case(&table.name))
        })
        .map(|table| TableSummary {
            name: table.name.clone(),
            columns: table.columns.len(),
            has_primary_key: !table.primary_key.is_empty(),
            foreign_keys: table.foreign_keys.len(),
            agent_access_enabled: !disabled_tables.contains(&table.name),
        })
        .collect();

    summaries.sort_by_cached_key(|summary| summary.name.to_lowercase());

    summaries
}

pub fn outline(table: &TableSchema) -> TableOutline {
    TableOutline {
        name: table.name.clone(),
        columns: table
            .columns
            .iter()
            .map(|column| OutlineColumn {
                name: column.name.clone(),
                native: column.native.clone(),
                nullable: column.nullable,
                default: default_text(column),
            })
            .collect(),
        primary_key: table.primary_key.clone(),
        indexes: table.indexes.iter().map(index).collect(),
        foreign_keys: table.foreign_keys.iter().map(foreign_key).collect(),
    }
}

pub fn structure(schema: &DatabaseSchema, table: &TableSchema) -> TableStructure {
    let unique_columns: Vec<&str> = table
        .indexes
        .iter()
        .filter(|index| index.unique && index.definition.is_none())
        .filter_map(|index| match index.columns.as_slice() {
            [column] => Some(column.as_str()),
            _ => None,
        })
        .collect();

    TableStructure {
        name: table.name.clone(),
        primary_key: table.primary_key.clone(),
        columns: table
            .columns
            .iter()
            .map(|column| {
                let kind = kind(column);
                let generated = column.generated.is_some();

                Column {
                    name: column.name.clone(),
                    kind,
                    db_type: column.native.clone(),
                    nullable: column.nullable,
                    default: default_text(column),
                    primary: table.primary_key.contains(&column.name),
                    auto_increment: column.auto_increment,
                    generated,
                    editable: kind != "binary" && !generated,
                    max_length: match column.kind {
                        Kind::Char(length) | Kind::Varchar(length) => length,
                        _ => None,
                    },
                    options: (kind == "enum").then(|| column.labels.clone()),
                    unique: unique_columns.contains(&column.name.as_str()),
                    references: table.foreign_keys.iter().find_map(|key| {
                        match (key.columns.as_slice(), key.referenced_columns.as_slice()) {
                            ([own], [referenced]) if *own == column.name => Some(Reference {
                                table: key.referenced_table.clone(),
                                column: referenced.clone(),
                            }),
                            _ => None,
                        }
                    }),
                }
            })
            .collect(),
        indexes: table.indexes.iter().map(index).collect(),
        foreign_keys: table.foreign_keys.iter().map(foreign_key).collect(),
        incoming_references: schema
            .tables
            .iter()
            .flat_map(|other| {
                other
                    .foreign_keys
                    .iter()
                    .filter(|key| key.referenced_table == table.name)
                    .map(|key| IncomingReference {
                        table: other.name.clone(),
                        columns: key.columns.clone(),
                        references_columns: key.referenced_columns.clone(),
                    })
            })
            .collect(),
    }
}

/// What a column holds, as the grid shows and filters it.
fn kind(column: &ColumnSchema) -> &'static str {
    match column.kind {
        Kind::Boolean => "boolean",
        Kind::SmallInt | Kind::Integer | Kind::BigInt | Kind::UnsignedBigInt => "integer",
        Kind::Decimal(_) | Kind::Float | Kind::Double => "decimal",
        Kind::Char(_) | Kind::Varchar(_) => "string",
        Kind::Text => "text",
        Kind::Binary | Kind::Geometry | Kind::Bits(_) => "binary",
        Kind::Date => "date",
        Kind::Time | Kind::Duration => "time",
        Kind::DateTime | Kind::TimestampTz => "datetime",
        Kind::Json => "json",
        Kind::Uuid => "uuid",
        Kind::Other if !column.labels.is_empty() => "enum",
        Kind::Other => "string",
    }
}

/// The default of a column as the structure shows it.
fn default_text(column: &ColumnSchema) -> Option<String> {
    column.default.as_ref().map(|default| match default {
        ColumnDefault::Null => "NULL".to_owned(),
        ColumnDefault::Text(text) => text.clone(),
        ColumnDefault::Number(number) => number.clone(),
        ColumnDefault::Bool(value) => value.to_string(),
        ColumnDefault::CurrentTimestamp => "CURRENT_TIMESTAMP".to_owned(),
        ColumnDefault::Expression(expression) => expression.clone(),
    })
}

fn index(index: &IndexSchema) -> Index {
    Index {
        name: index.name.clone(),
        columns: index.columns.iter().chain(&index.expressions).cloned().collect(),
        unique: index.unique,
    }
}

fn foreign_key(key: &ForeignKeySchema) -> ForeignKey {
    ForeignKey {
        name: key.name.clone(),
        columns: key.columns.clone(),
        references_table: key.referenced_table.clone(),
        references_columns: key.referenced_columns.clone(),
        on_update: key.on_update.clone(),
        on_delete: key.on_delete.clone(),
    }
}
