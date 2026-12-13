//! The structure of an existing table in the shape the designer edits, read with the inspection of the schema builder
//! as opendb read it with the one of Laravel.

use laravel::db::AnyConnection;
use laravel::db::schema::ReferentialAction;

use crate::designer::{ColumnDesign, DesignError, ForeignKeyDesign, IndexDesign, TableDesign, catalog};
use crate::tables::TableError;

/// The table as the database describes it.
///
/// # Errors
///
/// When the database does not answer, or has no such table.
pub async fn read(connection: &AnyConnection, table: &str) -> Result<TableDesign, DesignError> {
    let query = |error: laravel::Error| DesignError::Table(TableError::Query(super::runner::reason(&error)));
    let columns = connection.schema().columns(table).await.map_err(query)?;

    if columns.is_empty() {
        return Err(TableError::NotFound.into());
    }

    let indexes = connection.schema().indexes(table).await.map_err(query)?;
    let foreign_keys = connection.schema().foreign_keys(table).await.map_err(query)?;
    let primary = indexes.iter().find(|index| index.primary);

    Ok(TableDesign {
        name: table.to_owned(),
        columns: columns
            .iter()
            .map(|column| {
                let read = catalog::from_database(column);
                let (default_kind, default) = catalog::default_from_database(column.default.as_deref());

                ColumnDesign {
                    original: Some(column.name.clone()),
                    changed: false,
                    name: column.name.clone(),
                    kind: read.kind,
                    length: read.length,
                    precision: read.precision,
                    scale: read.scale,
                    unsigned: read.unsigned,
                    nullable: column.nullable,
                    default_kind,
                    default,
                    auto_increment: column.auto_increment,
                    options: read.options,
                    db_type: Some(column.type_name.clone()),
                }
            })
            .collect(),
        primary_key: primary.map(|index| index.columns.clone()).unwrap_or_default(),
        primary_key_name: primary.map(|index| index.name.clone()),
        indexes: indexes
            .iter()
            .filter(|index| !index.primary)
            .map(|index| IndexDesign {
                original: Some(index.name.clone()),
                name: Some(index.name.clone()),
                columns: index.columns.clone(),
                unique: index.unique,
            })
            .collect(),
        foreign_keys: foreign_keys
            .iter()
            .map(|foreign_key| ForeignKeyDesign {
                original: Some(
                    foreign_key
                        .name
                        .clone()
                        .unwrap_or_else(|| foreign_key.columns.join("_")),
                ),
                name: foreign_key.name.clone(),
                columns: foreign_key.columns.clone(),
                references_table: foreign_key.foreign_table.clone(),
                references_columns: foreign_key.foreign_columns.clone(),
                on_delete: action(foreign_key.on_delete),
                on_update: action(foreign_key.on_update),
            })
            .collect(),
    })
}

/// The action of a foreign key as the designer writes it, none for the default one.
fn action(action: ReferentialAction) -> Option<String> {
    match action {
        ReferentialAction::Cascade => Some("cascade".to_owned()),
        ReferentialAction::Restrict => Some("restrict".to_owned()),
        ReferentialAction::SetNull => Some("set null".to_owned()),
        ReferentialAction::SetDefault => Some("set default".to_owned()),
        _ => None,
    }
}

/// The action of the designer as the schema builder takes it.
pub fn referential_action(action: Option<&str>) -> Option<ReferentialAction> {
    match action? {
        "cascade" => Some(ReferentialAction::Cascade),
        "restrict" => Some(ReferentialAction::Restrict),
        "set null" => Some(ReferentialAction::SetNull),
        "set default" => Some(ReferentialAction::SetDefault),
        "no action" => Some(ReferentialAction::NoAction),
        _ => None,
    }
}
