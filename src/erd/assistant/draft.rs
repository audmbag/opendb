//! The tables of a plan drawn in the diagram before it runs, in the shape of the schema the diagram already draws: the
//! tables created or changed as they will be, each column marked as added, changed or dropped, and the tables dropped.

use serde::Serialize;

use crate::cloning::schema::DatabaseSchema;
use crate::designer::catalog::shown_type;
use crate::designer::{DefaultKind, ForeignKeyDesign, TableDesign};
use crate::erd::assistant::planner::{ChangeKind, SchemaChangePlan};
use crate::models::Driver;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColumnDraft {
    Added,
    Changed,
    Dropped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TableDraft {
    New,
    Changed,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DraftColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub draft: Option<ColumnDraft>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DraftIndex {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DraftForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub references_table: String,
    pub references_columns: Vec<String>,
    pub on_update: String,
    pub on_delete: String,
    /// A key the plan adds.
    pub draft: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DraftTable {
    pub name: String,
    /// The name the table has in the database, when the plan renames it.
    pub replaces: Option<String>,
    pub draft: TableDraft,
    pub columns: Vec<DraftColumn>,
    pub primary_key: Vec<String>,
    pub indexes: Vec<DraftIndex>,
    pub foreign_keys: Vec<DraftForeignKey>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SchemaDraft {
    pub tables: Vec<DraftTable>,
    pub dropped: Vec<String>,
}

/// The draft of the valid changes of the plan. `schema` gives the types of the columns kept as they are, as the
/// database declares them; the others are written as the database of `driver` will show them.
pub fn of(plan: &SchemaChangePlan, schema: &DatabaseSchema, driver: Driver) -> SchemaDraft {
    let mut draft = SchemaDraft::default();

    for change in plan.changes.iter().filter(|change| change.is_valid()) {
        match (&change.kind, &change.design) {
            (ChangeKind::Create, Some(design)) => {
                let foreign_keys: Vec<&ForeignKeyDesign> = design
                    .foreign_keys
                    .iter()
                    .chain(&change.deferred_foreign_keys)
                    .collect();

                draft
                    .tables
                    .push(table(design, None, None, &foreign_keys, (schema, driver)));
            }
            (ChangeKind::Alter, Some(design)) => {
                let foreign_keys: Vec<&ForeignKeyDesign> = design.foreign_keys.iter().collect();

                draft.tables.push(table(
                    design,
                    change.from.as_deref(),
                    change.current.as_ref(),
                    &foreign_keys,
                    (schema, driver),
                ));
            }
            (ChangeKind::Drop, _) => draft.dropped.extend(change.from.clone()),
            _ => {}
        }
    }

    draft
}

fn table(
    design: &TableDesign,
    from: Option<&str>,
    current: Option<&TableDesign>,
    foreign_keys: &[&ForeignKeyDesign],
    (schema, driver): (&DatabaseSchema, Driver),
) -> DraftTable {
    let declared = |name: &str| {
        from.and_then(|table| schema.table(table))
            .and_then(|table| table.columns.iter().find(|column| column.name == name))
            .map(|column| column.native.clone())
    };
    let mut columns: Vec<DraftColumn> = design
        .columns
        .iter()
        .map(|column| {
            let kept = column.original.as_deref().filter(|_| !column.changed);

            DraftColumn {
                name: column.name.clone(),
                kind: kept.and_then(declared).unwrap_or_else(|| shown_type(column, driver)),
                nullable: column.nullable,
                default: match column.default_kind {
                    DefaultKind::None => None,
                    DefaultKind::Current => Some("CURRENT_TIMESTAMP".to_owned()),
                    DefaultKind::Value | DefaultKind::Expression => column.default.clone(),
                },
                draft: match (current, &column.original) {
                    (None, _) => None,
                    (Some(_), None) => Some(ColumnDraft::Added),
                    (Some(_), Some(original)) if column.changed || *original != column.name => {
                        Some(ColumnDraft::Changed)
                    }
                    _ => None,
                },
            }
        })
        .collect();
    let kept: Vec<&str> = design
        .columns
        .iter()
        .filter_map(|column| column.original.as_deref())
        .collect();

    for column in current.map_or(&[][..], |current| current.columns.as_slice()) {
        if !kept.contains(&column.name.as_str()) {
            columns.push(DraftColumn {
                name: column.name.clone(),
                kind: declared(&column.name).unwrap_or_else(|| shown_type(column, driver)),
                nullable: column.nullable,
                default: None,
                draft: Some(ColumnDraft::Dropped),
            });
        }
    }

    DraftTable {
        name: design.name.clone(),
        replaces: from.filter(|from| *from != design.name).map(str::to_owned),
        draft: if current.is_some() {
            TableDraft::Changed
        } else {
            TableDraft::New
        },
        columns,
        primary_key: design.primary_key.clone(),
        indexes: design
            .indexes
            .iter()
            .map(|index| DraftIndex {
                name: index.name.clone().unwrap_or_else(|| {
                    let suffix = if index.unique { "unique" } else { "index" };

                    [design.name.as_str()]
                        .into_iter()
                        .chain(index.columns.iter().map(String::as_str))
                        .chain([suffix])
                        .collect::<Vec<_>>()
                        .join("_")
                }),
                columns: index.columns.clone(),
                unique: index.unique,
            })
            .collect(),
        foreign_keys: foreign_keys
            .iter()
            .map(|foreign_key| DraftForeignKey {
                name: foreign_key.name.clone().unwrap_or_else(|| {
                    [design.name.as_str()]
                        .into_iter()
                        .chain(foreign_key.columns.iter().map(String::as_str))
                        .chain(["foreign"])
                        .collect::<Vec<_>>()
                        .join("_")
                }),
                columns: foreign_key.columns.clone(),
                references_table: foreign_key.references_table.clone(),
                references_columns: foreign_key.references_columns.clone(),
                on_update: foreign_key.on_update.clone().unwrap_or_else(|| "no action".to_owned()),
                on_delete: foreign_key.on_delete.clone().unwrap_or_else(|| "no action".to_owned()),
                draft: foreign_key.original.is_none(),
            })
            .collect(),
    }
}
