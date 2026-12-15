//! The changes the user makes to the rows of a table in its grid: rows added, values changed and rows deleted, checked
//! together, shown as the statements they run, then applied in one transaction.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::statement;
use crate::cloning::connection::{Database, quote};
use crate::cloning::ddl::literal;
use crate::cloning::schema::{Family, TableSchema};
use crate::privileges::Privilege;
use crate::tables::record_form::{RecordField, holds, normalized};
use crate::tables::{Browser, TableError};

/// The most changes applied at once.
pub const MAX_CHANGES: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeType {
    Insert,
    Update,
    Delete,
}

/// A change as the grid sends it: the key of the row for an update or a deletion, the values for an insert or an update.
#[derive(Clone, Debug, Deserialize)]
pub struct Change {
    #[serde(rename = "type")]
    pub change_type: ChangeType,
    #[serde(default)]
    pub key: Map<String, Value>,
    #[serde(default)]
    pub values: Map<String, Value>,
}

/// Why the changes were not applied: the messages of each field, `changes.{index}` or `changes.{index}.values.{column}`,
/// a key of translation or a JSON `{key, params}`; or the error of the database.
#[derive(Debug)]
pub enum ChangesError {
    Invalid(Vec<(String, String)>),
    /// The change at this position failed, as the database or the missing row explains it: none was applied.
    Failed(usize, String),
    Table(TableError),
}

impl From<TableError> for ChangesError {
    fn from(error: TableError) -> Self {
        Self::Table(error)
    }
}

/// Each change of the grid needs the privilege of its kind on the table: INSERT, UPDATE or DELETE, and SELECT to find
/// its row.
pub fn require_privileges(browser: &Browser, table: &str, changes: &[Change]) -> Result<(), TableError> {
    let mut kinds: Vec<ChangeType> = changes.iter().map(|change| change.change_type).collect();

    kinds.dedup();

    for kind in kinds {
        browser.require(
            match kind {
                ChangeType::Insert => Privilege::Insert,
                ChangeType::Update => Privilege::Update,
                ChangeType::Delete => Privilege::Delete,
            },
            Some(table),
        )?;

        if kind != ChangeType::Insert {
            browser.require(Privilege::Select, Some(table))?;
        }
    }

    Ok(())
}

fn message(key: &str, params: Value) -> String {
    json!({ "key": key, "params": params }).to_string()
}

/// Check the changes, and give them with their values as the database expects them. A change naming a column it may not
/// set, or a row by anything else than its primary key, is refused, like a value its column doesn't take.
pub async fn validate(
    database: &mut Database,
    table: &TableSchema,
    changes: Vec<Change>,
) -> Result<Vec<Change>, ChangesError> {
    let mut errors = Vec::new();
    let mut validated = Vec::with_capacity(changes.len());

    for (index, mut change) in changes.into_iter().enumerate() {
        let at = format!("changes.{index}");

        if change.change_type != ChangeType::Insert {
            if table.primary_key.is_empty() {
                errors.push((
                    at,
                    message("tables.errors.no_primary_key", json!({ "table": table.name })),
                ));

                continue;
            }

            let mut named: Vec<&String> = change.key.keys().collect();
            let mut primary: Vec<&String> = table.primary_key.iter().collect();

            named.sort();
            primary.sort();

            if named != primary {
                errors.push((
                    at,
                    message(
                        "tables.errors.key_required",
                        json!({ "columns": table.primary_key.join(", ") }),
                    ),
                ));

                continue;
            }
        }

        if change.change_type == ChangeType::Delete {
            change.values.clear();
            validated.push(change);

            continue;
        }

        if change.change_type == ChangeType::Update && change.values.is_empty() {
            errors.push((at, "tables.errors.empty_change".to_owned()));

            continue;
        }

        let mut refused = false;
        let mut fields = Vec::new();

        for name in change.values.keys() {
            let column = table.column(name);
            let field = column
                .and_then(|column| RecordField::of(table, column))
                .filter(|field| !field.field_type.is_encoded());
            let primary = table.primary_key.contains(name);

            match (column, field) {
                (Some(_), Some(field)) if !(primary && change.change_type == ChangeType::Update) => fields.push(field),
                (Some(_), _) => {
                    refused = true;
                    errors.push((
                        format!("{at}.values.{name}"),
                        message("tables.errors.column_not_editable", json!({ "column": name })),
                    ));
                }
                (None, _) => {
                    refused = true;
                    errors.push((
                        format!("{at}.values.{name}"),
                        message(
                            "tables.errors.unknown_column",
                            json!({ "column": name, "table": table.name }),
                        ),
                    ));
                }
            }
        }

        if refused {
            continue;
        }

        let mut values = Map::new();
        let mut invalid = false;

        for field in &fields {
            let given = &change.values[&field.name];
            // An emptied cell of a number or a date has no value; an emptied text is an empty text.
            let empty =
                given.is_null() || (!field.is_textual() && given.as_str().is_some_and(|text| text.trim().is_empty()));
            let value = if empty {
                if field.nullable {
                    Ok(Value::Null)
                } else {
                    Err("validation.required".to_owned())
                }
            } else {
                normalized(field, given)
            };

            match value {
                Ok(value) => {
                    values.insert(field.name.clone(), value);
                }
                Err(error) => {
                    invalid = true;
                    errors.push((format!("{at}.values.{}", field.name), error));
                }
            }
        }

        if change.change_type == ChangeType::Insert {
            // A column the database numbers or fills with its default may be left out of a new row.
            for column in &table.columns {
                let required = !column.nullable && column.default.is_none() && !column.auto_increment;

                let typed = RecordField::of(table, column).is_some_and(|field| !field.field_type.is_encoded());

                if required && !values.contains_key(&column.name) && typed {
                    invalid = true;
                    errors.push((format!("{at}.values.{}", column.name), "validation.required".to_owned()));
                }
            }
        }

        if invalid {
            continue;
        }

        let except = (change.change_type == ChangeType::Update).then_some(&change.key);

        for field in &fields {
            let value = &values[&field.name];

            if value.is_null() {
                continue;
            }

            if field.unique && holds(database, &table.name, &field.name, "?", value, except).await? {
                invalid = true;
                errors.push((format!("{at}.values.{}", field.name), "validation.unique".to_owned()));
            }

            if let Some(reference) = &field.references
                && !holds(database, &reference.table, &reference.column, "?", value, None).await?
            {
                invalid = true;
                errors.push((format!("{at}.values.{}", field.name), "validation.exists".to_owned()));
            }
        }

        if !invalid {
            change.values = values;
            validated.push(change);
        }
    }

    if errors.is_empty() {
        Ok(validated)
    } else {
        Err(ChangesError::Invalid(errors))
    }
}

/// The statement running the change, its values bound.
pub fn statement(family: Family, table: &str, change: &Change) -> BoundQuery {
    let table = quote(family, table);
    let condition = |key: &Map<String, Value>| {
        key.keys()
            .map(|column| format!("{} = ?", quote(family, column)))
            .collect::<Vec<String>>()
            .join(" AND ")
    };
    let mut values: Vec<Value> = Vec::new();
    let sql = match change.change_type {
        ChangeType::Insert if change.values.is_empty() => match family {
            Family::Mysql => format!("INSERT INTO {table} () VALUES ()"),
            Family::Postgres | Family::Sqlite => format!("INSERT INTO {table} DEFAULT VALUES"),
        },
        ChangeType::Insert => {
            let columns: Vec<String> = change.values.keys().map(|column| quote(family, column)).collect();

            values.extend(change.values.values().cloned());

            format!(
                "INSERT INTO {table} ({}) VALUES ({})",
                columns.join(", "),
                vec!["?"; columns.len()].join(", ")
            )
        }
        ChangeType::Update => {
            let assignments: Vec<String> = change
                .values
                .keys()
                .map(|column| format!("{} = ?", quote(family, column)))
                .collect();

            values.extend(change.values.values().cloned());
            values.extend(change.key.values().cloned());

            format!(
                "UPDATE {table} SET {} WHERE {}",
                assignments.join(", "),
                condition(&change.key)
            )
        }
        ChangeType::Delete => {
            values.extend(change.key.values().cloned());

            format!("DELETE FROM {table} WHERE {}", condition(&change.key))
        }
    };

    BoundQuery::new(&sql, Some(&Value::Array(values))).expect("the placeholders are the values given")
}

/// The statement as the user reads it, its values written in place.
pub fn readable(family: Family, table: &str, change: &Change) -> String {
    let query = statement(family, table, change);
    let sql = query.sql_with(|position| match &query.values[position - 1] {
        Value::Null => "NULL".to_owned(),
        Value::Bool(value) => match family {
            Family::Postgres => value.to_string(),
            Family::Mysql | Family::Sqlite => u8::from(*value).to_string(),
        },
        Value::Number(number) => number.to_string(),
        Value::String(text) => literal(family, text),
        other => literal(family, &other.to_string()),
    });

    format!("{sql};")
}

/// The counts of the rows inserted, updated and deleted.
#[derive(Debug, Default, serde::Serialize)]
pub struct Applied {
    pub inserted: usize,
    pub updated: usize,
    pub deleted: usize,
}

/// Apply the checked changes in one transaction: a change that fails, or names a row that is gone, cancels them all.
pub async fn apply(database: &mut Database, table: &str, changes: &[Change]) -> Result<Applied, ChangesError> {
    let family = database.family();

    database
        .execute(match family {
            Family::Mysql => "START TRANSACTION",
            Family::Postgres | Family::Sqlite => "BEGIN",
        })
        .await
        .map_err(TableError::from)?;

    let applied = run(database, table, changes).await;
    let ended = database
        .execute(if applied.is_ok() { "COMMIT" } else { "ROLLBACK" })
        .await;

    match (applied, ended) {
        (Ok(applied), Ok(_)) => Ok(applied),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(ChangesError::Table(error.into())),
    }
}

async fn run(database: &mut Database, table: &str, changes: &[Change]) -> Result<Applied, ChangesError> {
    let family = database.family();
    let mut applied = Applied::default();

    for (index, change) in changes.iter().enumerate() {
        let query = statement(family, table, change);
        let affected = statement::write(database, &query)
            .await
            .map_err(|error| ChangesError::Failed(index, statement::error_message(&error)))?;

        // MySQL counts as changed only the rows whose values really change: an update keeping them is no error.
        if affected == 0 && (change.change_type == ChangeType::Delete || !exists(database, table, &change.key).await?) {
            return Err(ChangesError::Failed(index, "tables.errors.row_gone".to_owned()));
        }

        match change.change_type {
            ChangeType::Insert => applied.inserted += 1,
            ChangeType::Update => applied.updated += 1,
            ChangeType::Delete => applied.deleted += 1,
        }
    }

    Ok(applied)
}

async fn exists(database: &mut Database, table: &str, key: &Map<String, Value>) -> Result<bool, TableError> {
    let family = database.family();
    let conditions: Vec<String> = key
        .keys()
        .map(|column| format!("{} = ?", quote(family, column)))
        .collect();
    let sql = format!(
        "SELECT 1 FROM {} WHERE {}",
        quote(family, table),
        conditions.join(" AND ")
    );
    let query =
        BoundQuery::new(&sql, Some(&Value::Array(key.values().cloned().collect()))).map_err(TableError::Query)?;

    Ok(!statement::read_only(database, &query, 1)
        .await
        .map_err(TableError::Query)?
        .rows
        .is_empty())
}
