//! The changes of structure the assistant asks for, written in a short form, read against the database: each one
//! becomes the complete design the designer of tables runs, checked by the same rules as its form.

use std::collections::HashMap;
use std::sync::LazyLock;

use laravel::db::{AnyConnection, Driver as Engine};
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::{english, guards};
use crate::designer::agent_input::{
    self, COLUMN_ATTRIBUTES, column, foreign_key, index, key_type, objects, same_key_type, strings,
};
use crate::designer::{ColumnDesign, DesignError, ForeignKeyDesign, IndexDesign, TableDesign, reader, validator};
use crate::models::Driver;
use crate::privileges::Privilege;
use crate::tables::{Browser, TableError};

/// The statements the assistant may run as they are: they change the structure, never the rows.
static RAW_STATEMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(create|alter|drop|comment|rename)\b").expect("the pattern of a raw statement is valid")
});

/// What a change does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Create,
    Alter,
    Drop,
    Raw,
    /// An action the assistant named that does not exist.
    Unknown(String),
}

impl ChangeKind {
    fn parse(action: &str) -> Self {
        match action {
            "create_table" => Self::Create,
            "alter_table" => Self::Alter,
            "drop_table" => Self::Drop,
            "raw_sql" => Self::Raw,
            other => Self::Unknown(other.to_owned()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Create => "create_table",
            Self::Alter => "alter_table",
            Self::Drop => "drop_table",
            Self::Raw => "raw_sql",
            Self::Unknown(action) => action,
        }
    }

    /// The order the changes run in: the tables created, changed, the statements run as they are, the tables dropped.
    fn rank(&self) -> u8 {
        match self {
            Self::Create | Self::Unknown(_) => 0,
            Self::Alter => 1,
            Self::Raw => 2,
            Self::Drop => 3,
        }
    }
}

impl Serialize for ChangeKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Why a change cannot be made: a message of lang/, a key or a JSON `{key, params}`, or the text of the database, about
/// a field of the design when the rules of the designer refused it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Problem {
    pub field: Option<String>,
    pub message: String,
}

impl Problem {
    fn keyed(key: &str, params: &[(&str, &str)]) -> Self {
        let params: Map<String, Value> = params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), Value::String((*value).to_owned())))
            .collect();

        Self {
            field: None,
            message: json!({ "key": key, "params": params }).to_string(),
        }
    }

    fn text(message: impl Into<String>) -> Self {
        Self {
            field: None,
            message: message.into(),
        }
    }

    /// The problem in English, for the agent.
    pub fn english(&self) -> String {
        match &self.field {
            Some(field) => format!("{field}: {}", agent_input::english_message(field, &self.message)),
            None => agent_input::english_message("", &self.message),
        }
    }
}

/// One change of structure asked by the assistant, once read against the database: the design the table will have, the
/// statement to run as it is, or the reasons it cannot be made.
#[derive(Clone, Debug)]
pub struct SchemaChange {
    pub kind: ChangeKind,
    /// The name the table has once changed, none for a statement run as it is.
    pub table: Option<String>,
    /// The name the table has in the database, for a table changed or dropped.
    pub from: Option<String>,
    /// The table as it will be.
    pub design: Option<TableDesign>,
    /// The table as the database describes it, for a table changed.
    pub current: Option<TableDesign>,
    pub statement: Option<String>,
    pub destructive: bool,
    /// The keys added once the tables they reference are created.
    pub deferred_foreign_keys: Vec<ForeignKeyDesign>,
    pub problems: Vec<Problem>,
}

impl SchemaChange {
    fn new(kind: ChangeKind, table: Option<String>) -> Self {
        Self {
            kind,
            table,
            from: None,
            design: None,
            current: None,
            statement: None,
            destructive: false,
            deferred_foreign_keys: Vec::new(),
            problems: Vec::new(),
        }
    }

    fn failed(kind: ChangeKind, table: Option<String>, problems: Vec<Problem>) -> Self {
        Self {
            problems,
            ..Self::new(kind, table)
        }
    }

    pub fn is_valid(&self) -> bool {
        self.problems.is_empty()
    }

    /// What the change is about, as its problems name it.
    pub fn label(&self) -> String {
        match &self.table {
            Some(table) => format!("{} {table}", self.kind.as_str()),
            None => self.kind.as_str().to_owned(),
        }
    }

    /// The table without the keys added once the tables they reference exist.
    fn with_deferred_foreign_keys(mut self, deferred: Vec<ForeignKeyDesign>) -> Self {
        if let Some(design) = self.design.as_mut() {
            design
                .foreign_keys
                .retain(|foreign_key| !deferred.contains(foreign_key));
        }

        self.deferred_foreign_keys = deferred;

        self
    }
}

/// The changes asked at once by the assistant, in the order they run: the tables created first, those referenced by
/// others before them, then the tables changed, the statements run as they are, and the tables dropped.
#[derive(Clone, Debug)]
pub struct SchemaChangePlan {
    pub changes: Vec<SchemaChange>,
}

impl SchemaChangePlan {
    pub fn is_valid(&self) -> bool {
        !self.changes.is_empty() && self.changes.iter().all(SchemaChange::is_valid)
    }

    /// Whether a change may lose data or break what relies on the structure: a table, a column, an index or a key
    /// dropped, a column changed or renamed, a table renamed, or a statement the application cannot read.
    pub fn is_destructive(&self) -> bool {
        self.changes.iter().any(|change| change.destructive)
    }

    /// The reasons the changes cannot be made, in English for the agent, each one naming the change it is about.
    pub fn english_errors(&self) -> Vec<String> {
        self.changes
            .iter()
            .flat_map(|change| {
                change
                    .problems
                    .iter()
                    .map(move |problem| format!("{}: {}", change.label(), problem.english()))
            })
            .collect()
    }
}

/// Where the changes are read: the database as the user reaches it, with the tables hidden from the agent.
pub struct Planner<'a> {
    pub browser: &'a Browser,
    pub connection: &'a AnyConnection,
    pub driver: Driver,
    /// The tables the user disabled for the agent, and those they hold no privilege on.
    pub hidden: &'a [String],
}

impl Planner<'_> {
    /// The changes as the assistant writes them, read against the database.
    pub async fn plan(&self, changes: &[Value]) -> SchemaChangePlan {
        let existing: Vec<String> = self
            .browser
            .schema
            .tables
            .iter()
            .map(|table| table.name.clone())
            .filter(|name| !self.is_hidden(name))
            .collect();
        let created: Vec<String> = changes
            .iter()
            .filter(|change| change["action"] == "create_table")
            .filter_map(|change| change["table"].as_str().map(str::to_owned))
            .collect();
        let mut touched: Vec<String> = Vec::new();
        let mut planned = Vec::new();
        let empty = Map::new();

        for change in changes {
            let change = change.as_object().unwrap_or(&empty);
            let kind = ChangeKind::parse(change.get("action").and_then(Value::as_str).unwrap_or_default());
            let table = change.get("table").and_then(Value::as_str).map(str::to_owned);
            let read = self
                .change(change, &kind, table.as_deref(), &existing, &created, &mut touched)
                .await;

            planned.push(read.unwrap_or_else(|problems| SchemaChange::failed(kind, table, problems)));
        }

        let planned = self.with_foreign_key_types(planned).await;

        SchemaChangePlan {
            changes: ordered(planned),
        }
    }

    async fn change(
        &self,
        change: &Map<String, Value>,
        kind: &ChangeKind,
        table: Option<&str>,
        existing: &[String],
        created: &[String],
        touched: &mut Vec<String>,
    ) -> Result<SchemaChange, Vec<Problem>> {
        if let ChangeKind::Unknown(action) = kind {
            return Err(vec![Problem::keyed(
                "erd.assistant.errors.unknown_action",
                &[("action", action)],
            )]);
        }

        let table = table.unwrap_or_default();

        if *kind != ChangeKind::Raw {
            if table.is_empty() {
                return Err(vec![Problem::keyed("erd.assistant.errors.table_required", &[])]);
            }

            if self.is_hidden(table) {
                return Err(vec![Problem::keyed("erd.assistant.errors.hidden", &[("table", table)])]);
            }

            let (privilege, on) = match kind {
                ChangeKind::Create => (Privilege::Create, None),
                ChangeKind::Alter => (Privilege::Alter, Some(table)),
                _ => (Privilege::Drop, Some(table)),
            };

            self.browser
                .access
                .require(privilege, on)
                .map_err(|denial| vec![Problem::text(denial.message())])?;

            if touched.iter().any(|name| name == table) {
                return Err(vec![Problem::keyed("erd.assistant.errors.twice", &[("table", table)])]);
            }

            touched.push(table.to_owned());
        }

        match kind {
            ChangeKind::Create => self.create(change, table, existing, created),
            ChangeKind::Alter => self.alter(change, table, existing, created).await,
            ChangeKind::Drop => drop(table, existing),
            _ => self.raw(change),
        }
    }

    fn is_hidden(&self, table: &str) -> bool {
        self.hidden.iter().any(|hidden| hidden.eq_ignore_ascii_case(table))
    }

    fn create(
        &self,
        change: &Map<String, Value>,
        table: &str,
        existing: &[String],
        created: &[String],
    ) -> Result<SchemaChange, Vec<Problem>> {
        if existing.iter().any(|name| name == table) {
            return Err(vec![Problem::keyed("erd.assistant.errors.exists", &[("table", table)])]);
        }

        let columns: Vec<Value> = objects(change.get("columns")).into_iter().map(column).collect();
        let primary_key = match change.get("primaryKey") {
            Some(Value::Array(_)) => strings(change.get("primaryKey")),
            _ => columns
                .iter()
                .find(|column| column["autoIncrement"].as_bool().unwrap_or(false))
                .and_then(|column| column["name"].as_str())
                .map(|name| vec![name.to_owned()])
                .unwrap_or_default(),
        };
        let input = json!({
            "name": table,
            "columns": columns,
            "primaryKey": primary_key,
            "indexes": objects(change.get("indexes")).into_iter().map(index).collect::<Vec<_>>(),
            "foreignKeys": objects(change.get("foreignKeys")).into_iter().map(foreign_key).collect::<Vec<_>>(),
        });
        let design = validator::validate(&input, None).map_err(invalid)?;

        self.assert_references(&design.foreign_keys, existing, created)?;

        let mut planned = SchemaChange::new(ChangeKind::Create, Some(table.to_owned()));

        planned.design = Some(design);

        Ok(planned)
    }

    /// The table as the database describes it, with the columns, indexes and keys the assistant adds, changes or drops.
    /// The indexes and keys of a dropped column go with it, those of a renamed column follow it.
    async fn alter(
        &self,
        change: &Map<String, Value>,
        table: &str,
        existing: &[String],
        created: &[String],
    ) -> Result<SchemaChange, Vec<Problem>> {
        let missing = || vec![Problem::keyed("erd.assistant.errors.missing", &[("table", table)])];

        if !existing.iter().any(|name| name == table) {
            return Err(missing());
        }

        let current = match reader::read(self.connection, table).await {
            Ok(current) => current,
            Err(DesignError::Table(TableError::NotFound)) => return Err(missing()),
            Err(error) => return Err(vec![failure(error)]),
        };
        let column_missing = |column: &str| {
            vec![Problem::keyed(
                "erd.assistant.errors.column_missing",
                &[("table", table), ("column", column)],
            )]
        };
        let drop_columns = strings(change.get("dropColumns"));

        if let Some(name) = drop_columns.iter().find(|name| current.column(name).is_none()) {
            return Err(column_missing(name));
        }

        let mut destructive = !drop_columns.is_empty();
        let mut renames: HashMap<String, String> = HashMap::new();
        let mut columns: Vec<Value> = current
            .columns
            .iter()
            .filter(|column| !drop_columns.contains(&column.name))
            .map(|column| serde_json::to_value(column).unwrap_or_default())
            .collect();

        for changed in objects(change.get("changeColumns")) {
            let name = changed.get("name").and_then(Value::as_str).unwrap_or_default();
            let Some(position) = columns.iter().position(|column| column["name"] == name) else {
                return Err(column_missing(name));
            };
            let attributes: Map<String, Value> = changed
                .iter()
                .filter(|(key, _)| COLUMN_ATTRIBUTES.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();

            if !attributes.is_empty() {
                let mut base = columns[position].as_object().cloned().unwrap_or_default();

                // A new default value without a kind is a value, whatever the default the column had.
                if attributes.contains_key("default") && !attributes.contains_key("defaultKind") {
                    base.remove("defaultKind");
                }

                base.extend(attributes);

                let mut rewritten = column(&base);

                rewritten["original"] = json!(name);
                rewritten["changed"] = json!(true);
                columns[position] = rewritten;
            }

            if let Some(new_name) = changed.get("newName").and_then(Value::as_str)
                && new_name != name
            {
                columns[position]["name"] = json!(new_name);
                renames.insert(name.to_owned(), new_name.to_owned());
            }

            destructive = true;
        }

        columns.extend(objects(change.get("addColumns")).into_iter().map(column));

        let follow = |names: &[String]| -> Vec<String> {
            names
                .iter()
                .map(|name| renames.get(name).cloned().unwrap_or_else(|| name.clone()))
                .collect()
        };
        let keeps = |names: &[String]| !names.iter().any(|name| drop_columns.contains(name));

        let drop_indexes = strings(change.get("dropIndexes"));
        let indexes: Vec<IndexDesign> = current
            .indexes
            .iter()
            .filter(|index| {
                let name = index.name.as_ref().or(index.original.as_ref());

                !name.is_some_and(|name| drop_indexes.contains(name)) && keeps(&index.columns)
            })
            .map(|index| IndexDesign {
                columns: follow(&index.columns),
                ..index.clone()
            })
            .collect();

        let drop_foreign_keys = strings(change.get("dropForeignKeys"));
        let foreign_keys: Vec<ForeignKeyDesign> = current
            .foreign_keys
            .iter()
            .filter(|foreign_key| {
                let is_dropped = [foreign_key.name.as_ref(), foreign_key.original.as_ref()]
                    .into_iter()
                    .flatten()
                    .chain(std::iter::once(&foreign_key.columns.join(",")))
                    .any(|name| drop_foreign_keys.contains(name));

                !is_dropped && keeps(&foreign_key.columns)
            })
            .map(|foreign_key| ForeignKeyDesign {
                columns: follow(&foreign_key.columns),
                ..foreign_key.clone()
            })
            .collect();

        let added: Vec<Value> = objects(change.get("addForeignKeys"))
            .into_iter()
            .map(foreign_key)
            .collect();
        let current_primary_key = follow(&current.primary_key);
        let primary_key = match change.get("primaryKey") {
            Some(Value::Array(_)) => strings(change.get("primaryKey")),
            _ => current_primary_key
                .iter()
                .filter(|name| !drop_columns.contains(name))
                .cloned()
                .collect(),
        };
        let rename = change
            .get("rename")
            .and_then(Value::as_str)
            .filter(|rename| !rename.is_empty() && *rename != table);

        if let Some(rename) = rename
            && existing.iter().chain(created).any(|name| name == rename)
        {
            return Err(vec![Problem::keyed(
                "erd.assistant.errors.exists",
                &[("table", rename)],
            )]);
        }

        let mut all_indexes: Vec<Value> = indexes
            .iter()
            .map(|index| serde_json::to_value(index).unwrap_or_default())
            .collect();

        all_indexes.extend(objects(change.get("addIndexes")).into_iter().map(index));

        let mut all_foreign_keys: Vec<Value> = foreign_keys
            .iter()
            .map(|foreign_key| serde_json::to_value(foreign_key).unwrap_or_default())
            .collect();

        all_foreign_keys.extend(added);

        let input = json!({
            "name": rename.unwrap_or(table),
            "columns": columns,
            "primaryKey": primary_key,
            "indexes": all_indexes,
            "foreignKeys": all_foreign_keys,
        });
        let design = validator::validate(&input, Some(table)).map_err(invalid)?;
        let new_foreign_keys: Vec<ForeignKeyDesign> = design
            .foreign_keys
            .iter()
            .filter(|foreign_key| foreign_key.original.is_none())
            .cloned()
            .collect();

        self.assert_references(&new_foreign_keys, existing, created)?;

        destructive = destructive
            || rename.is_some()
            || indexes.len() < current.indexes.len()
            || foreign_keys.len() < current.foreign_keys.len()
            || design.primary_key != current_primary_key;

        let mut planned = SchemaChange::new(ChangeKind::Alter, Some(design.name.clone()));

        planned.from = Some(table.to_owned());
        planned.design = Some(design);
        planned.current = Some(current);
        planned.destructive = destructive;

        Ok(planned)
    }

    fn raw(&self, change: &Map<String, Value>) -> Result<SchemaChange, Vec<Problem>> {
        let statement = change
            .get("statement")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .trim_end_matches(';')
            .trim()
            .to_owned();

        if statement.is_empty() || !RAW_STATEMENT.is_match(&statement) {
            return Err(vec![Problem::keyed("erd.assistant.errors.raw_only_ddl", &[])]);
        }

        let query = BoundQuery::new(&statement, None).map_err(|error| vec![Problem::text(error)])?;

        guards::assert_writable(&query, self.driver).map_err(|error| vec![Problem::text(error)])?;

        if guards::assert_query_allowed(&statement, self.hidden).is_err() {
            return Err(vec![Problem::keyed("erd.assistant.errors.raw_hidden", &[])]);
        }

        self.browser
            .assert_query_allowed(&statement)
            .map_err(|denial| vec![Problem::text(denial.message())])?;

        let mut planned = SchemaChange::new(ChangeKind::Raw, None);

        planned.statement = Some(statement);
        planned.destructive = true;

        Ok(planned)
    }

    /// Refuse a key to a table that neither exists nor is created by the plan, or that is hidden from the agent.
    fn assert_references(
        &self,
        foreign_keys: &[ForeignKeyDesign],
        existing: &[String],
        created: &[String],
    ) -> Result<(), Vec<Problem>> {
        for foreign_key in foreign_keys {
            let referenced = &foreign_key.references_table;

            if self.is_hidden(referenced) || !existing.iter().chain(created).any(|name| name == referenced) {
                return Err(vec![Problem::keyed(
                    "erd.assistant.errors.reference_missing",
                    &[("table", referenced)],
                )]);
            }
        }

        Ok(())
    }

    /// The changes whose new foreign keys reference a missing column, or on MySQL and MariaDB a column of another type,
    /// refused: these engines refuse a key between an INT UNSIGNED and a BIGINT, and their preview only writes the
    /// statements without running them.
    async fn with_foreign_key_types(&self, changes: Vec<SchemaChange>) -> Vec<SchemaChange> {
        let checks_types = matches!(self.connection.driver(), Engine::MySql | Engine::MariaDb);
        let mut designs: HashMap<String, Option<TableDesign>> = changes
            .iter()
            .filter_map(|change| Some((change.table.clone()?, Some(change.design.clone()?))))
            .collect();
        let mut checked = Vec::with_capacity(changes.len());

        for change in changes {
            let Some(design) = change.design.as_ref().filter(|_| change.is_valid()) else {
                checked.push(change);

                continue;
            };
            let table = change.table.clone().unwrap_or_default();
            let mut problems = Vec::new();

            for foreign_key in design.foreign_keys.iter().filter(|key| key.original.is_none()) {
                for (position, name) in foreign_key.columns.iter().enumerate() {
                    let local = self.column(&mut designs, &table, name).await;
                    let referenced_name = foreign_key
                        .references_columns
                        .get(position)
                        .cloned()
                        .unwrap_or_default();
                    let Some(referenced) = self
                        .column(&mut designs, &foreign_key.references_table, &referenced_name)
                        .await
                    else {
                        problems.push(Problem::keyed(
                            "erd.assistant.errors.referenced_column_missing",
                            &[("table", &foreign_key.references_table), ("column", &referenced_name)],
                        ));

                        continue;
                    };

                    if let Some(local) = local.filter(|_| checks_types)
                        && !same_key_type(&local.kind, local.unsigned, &referenced.kind, referenced.unsigned)
                    {
                        problems.push(Problem::keyed(
                            "erd.assistant.errors.key_type",
                            &[
                                ("column", name),
                                ("type", &key_type(&local.kind, local.unsigned)),
                                (
                                    "reference",
                                    &format!("{}.{referenced_name}", foreign_key.references_table),
                                ),
                                ("referenced_type", &key_type(&referenced.kind, referenced.unsigned)),
                            ],
                        ));
                    }
                }
            }

            checked.push(if problems.is_empty() {
                change
            } else {
                SchemaChange::failed(change.kind, change.table, problems)
            });
        }

        checked
    }

    /// A column of a table of the plan, or of the database, read once.
    async fn column(
        &self,
        designs: &mut HashMap<String, Option<TableDesign>>,
        table: &str,
        name: &str,
    ) -> Option<ColumnDesign> {
        if !designs.contains_key(table) {
            designs.insert(table.to_owned(), reader::read(self.connection, table).await.ok());
        }

        designs.get(table)?.as_ref()?.column(name).cloned()
    }
}

fn drop(table: &str, existing: &[String]) -> Result<SchemaChange, Vec<Problem>> {
    if !existing.iter().any(|name| name == table) {
        return Err(vec![Problem::keyed(
            "erd.assistant.errors.missing",
            &[("table", table)],
        )]);
    }

    let mut planned = SchemaChange::new(ChangeKind::Drop, Some(table.to_owned()));

    planned.from = Some(table.to_owned());
    planned.destructive = true;

    Ok(planned)
}

/// The values the rules of the designer refused, by field.
fn invalid(errors: Vec<(String, String)>) -> Vec<Problem> {
    errors
        .into_iter()
        .map(|(field, message)| Problem {
            field: Some(field),
            message,
        })
        .collect()
}

/// The reason the designer gave, as the database said it or as a message of lang/.
fn failure(error: DesignError) -> Problem {
    match error {
        DesignError::Failed { message, .. } => Problem::text(message),
        DesignError::Table(error) => Problem::text(error.to_string()),
        DesignError::Invalid(errors) => Problem::text(
            errors
                .into_iter()
                .map(|(field, message)| format!("{field}: {}", english::message(&message, &[])))
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

/// The tables created first, each one after the tables it references; a table in a cycle is created without the keys
/// to the tables created after it, added once they exist. The tables dropped come last.
fn ordered(changes: Vec<SchemaChange>) -> Vec<SchemaChange> {
    let (mut creates, mut others): (Vec<SchemaChange>, Vec<SchemaChange>) = changes
        .into_iter()
        .partition(|change| change.kind == ChangeKind::Create && change.is_valid());
    let mut pending_names: Vec<String> = creates.iter().filter_map(|change| change.table.clone()).collect();
    let mut sorted = Vec::with_capacity(creates.len() + others.len());

    while !creates.is_empty() {
        let pending = |change: &SchemaChange, names: &[String]| -> Vec<ForeignKeyDesign> {
            change
                .design
                .as_ref()
                .map(|design| {
                    design
                        .foreign_keys
                        .iter()
                        .filter(|key| {
                            Some(&key.references_table) != change.table.as_ref()
                                && names.contains(&key.references_table)
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        let next = match creates
            .iter()
            .position(|change| pending(change, &pending_names).is_empty())
        {
            Some(next) => creates.remove(next),
            None => {
                // A cycle: the first table waits for no one, its keys to the others are added afterwards.
                let first = creates.remove(0);
                let deferred = pending(&first, &pending_names);

                first.with_deferred_foreign_keys(deferred)
            }
        };

        pending_names.retain(|name| Some(name) != next.table.as_ref());
        sorted.push(next);
    }

    others.sort_by_key(|change| change.kind.rank());
    sorted.extend(others);

    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn created(name: &str, references: &[&str]) -> SchemaChange {
        let mut change = SchemaChange::new(ChangeKind::Create, Some(name.to_owned()));

        change.design = Some(TableDesign {
            name: name.to_owned(),
            columns: Vec::new(),
            primary_key: Vec::new(),
            primary_key_name: None,
            indexes: Vec::new(),
            foreign_keys: references
                .iter()
                .map(|referenced| ForeignKeyDesign {
                    original: None,
                    name: None,
                    columns: vec![format!("{referenced}_id")],
                    references_table: (*referenced).to_owned(),
                    references_columns: vec!["id".to_owned()],
                    on_delete: None,
                    on_update: None,
                })
                .collect(),
        });

        change
    }

    #[test]
    fn the_tables_referenced_are_created_first_and_the_drops_run_last() {
        let mut dropped = SchemaChange::new(ChangeKind::Drop, Some("old".to_owned()));
        dropped.from = Some("old".to_owned());

        let order: Vec<String> = ordered(vec![
            dropped,
            created("invoices", &["customers"]),
            SchemaChange::new(ChangeKind::Alter, Some("orders".to_owned())),
            created("customers", &[]),
        ])
        .into_iter()
        .map(|change| change.label())
        .collect();

        assert_eq!(
            order,
            [
                "create_table customers",
                "create_table invoices",
                "alter_table orders",
                "drop_table old"
            ]
        );
    }

    #[test]
    fn a_cycle_adds_the_keys_of_its_first_table_once_the_others_exist() {
        let plan = ordered(vec![created("a", &["b"]), created("b", &["a"])]);

        assert_eq!(plan[0].table.as_deref(), Some("a"));
        assert!(
            plan[0]
                .design
                .as_ref()
                .is_some_and(|design| design.foreign_keys.is_empty())
        );
        assert_eq!(plan[0].deferred_foreign_keys.len(), 1);
        assert_eq!(plan[1].design.as_ref().map(|design| design.foreign_keys.len()), Some(1));
    }
}
