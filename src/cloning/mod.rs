//! The cloning of a database into another, of the same engine or not: its schema, its rows, anonymised as the user
//! chose, then its foreign keys.

pub mod anonymisation;
pub mod connection;
pub mod copy;
pub mod ddl;
pub mod expression;
pub mod progress;
pub mod schema;
pub mod trigger;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use laravel::db::sqlx;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::cloning::anonymisation::{AnonymisationError, AnonymisationRequest, Anonymiser};
use crate::cloning::connection::{Database, quote};
use crate::cloning::copy::CopyError;
use crate::cloning::ddl::{Dialects, IndexSkipped, TableExtras, literal};
use crate::cloning::expression::{NotPortable, Translator};
use crate::cloning::progress::{CloningProgress, Phase};
use crate::cloning::schema::{
    ColumnDefault, DatabaseSchema, Family, ForeignKeySchema, Kind, TableSchema, TriggerSchema, ViewSchema,
};
use crate::cloning::trigger::Translated;
use crate::models::{ConnectionError, ConnectionSettings, Driver};
use crate::ssh::Tunnels;

/// The switches of the cloning, as the page sends them.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct CloningOptions {
    /// Add to a table the target already has the columns of the source it lacks.
    #[serde(default = "enabled")]
    pub enforce_column_types: bool,
    /// Copy the rows without checking their foreign keys.
    #[serde(default = "enabled")]
    pub disable_fk_checks: bool,
    /// Drop the tables of the target that the source doesn't have.
    #[serde(default)]
    pub drop_unknown_tables: bool,
    /// Drop the columns of the target's tables that the source doesn't have.
    #[serde(default)]
    pub drop_extra_columns: bool,
    /// Stop at the first table that fails.
    #[serde(default)]
    pub break_on_failure: bool,
}

fn enabled() -> bool {
    true
}

impl Default for CloningOptions {
    fn default() -> Self {
        Self {
            enforce_column_types: true,
            disable_fk_checks: true,
            drop_unknown_tables: false,
            drop_extra_columns: false,
            break_on_failure: false,
        }
    }
}

pub struct CloningRequest {
    pub source: ConnectionSettings,
    pub target: ConnectionSettings,
    pub create_database: bool,
    pub options: CloningOptions,
    /// The tables the user left out.
    pub excluded: Vec<String>,
    /// The transformation of the columns; none keeps every value.
    pub anonymisation: Option<AnonymisationRequest>,
}

#[derive(Debug, thiserror::Error)]
pub enum CloningError {
    #[error("The cloning was cancelled")]
    Cancelled,
    #[error("{0}")]
    Connection(#[from] ConnectionError),
    /// A transformation the source's column doesn't take: the cloning didn't start.
    #[error("{}", .0.message())]
    Anonymisation(AnonymisationError),
    #[error("{0}")]
    Database(String),
}

impl From<sqlx::Error> for CloningError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(match &error {
            sqlx::Error::Database(database) => database.message().to_owned(),
            _ => error.to_string(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TableStatus {
    Transferred,
    Failed,
    /// Left out by the user.
    SkippedByFlag,
    /// Its foreign keys need a table the user left out.
    SkippedByCascade,
    /// The target couldn't make it.
    SkippedBySchemaFailure,
    /// Not reached: an earlier table failed and the cloning stops at the first failure.
    SkippedByFailure,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableReport {
    pub name: String,
    pub status: TableStatus,
    pub rows: u64,
    pub expected_rows: Option<i64>,
    pub error: Option<String>,
    pub duration_ms: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CloningStatus {
    Success,
    /// Done, but a table failed or a part of the schema couldn't be made.
    Warning,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloningReport {
    pub status: CloningStatus,
    pub successful: bool,
    pub source: String,
    pub target: String,
    pub tables: Vec<TableReport>,
    pub total_rows: u64,
    pub duration_seconds: f64,
    pub warnings: Vec<String>,
}

/// Clone the source into the target. A table that fails doesn't stop the others, unless the options say so.
pub async fn clone_database(
    request: &CloningRequest,
    tunnels: &Tunnels,
    progress: &CloningProgress,
) -> Result<CloningReport, CloningError> {
    let started = Instant::now();

    progress.phase_started(Phase::Preparing);

    let mut source = Database::open(&request.source, tunnels, false).await?;
    // The anonymisation is checked against the source before the target is touched.
    let prepared = match DatabaseSchema::read(&mut source).await {
        Ok(schema) => match &request.anonymisation {
            Some(anonymisation) => Anonymiser::new(anonymisation, &schema)
                .map(|anonymiser| (schema, Some(anonymiser)))
                .map_err(CloningError::Anonymisation),
            None => Ok((schema, None)),
        },
        Err(error) => Err(CloningError::from(error)),
    };
    let (source_schema, mut anonymiser) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            source.close().await;
            return Err(error);
        }
    };

    if let Some(anonymiser) = anonymiser.as_mut() {
        let checked = match anonymiser.read_keys(&mut source).await {
            Ok(()) => anonymiser.check_distinct_values(&mut source, &request.excluded).await,
            Err(error) => Err(error.into()),
        };

        if let Err(error) = checked {
            source.close().await;
            return Err(error);
        }
    }
    let opened = async {
        if request.create_database {
            connection::create_database(&request.target, tunnels).await?;
        }

        Database::open(&request.target, tunnels, request.create_database).await
    };
    let mut target = match opened.await {
        Ok(target) => target,
        Err(error) => {
            source.close().await;
            return Err(error.into());
        }
    };
    let result = Cloning::new(request, &mut source, &mut target, anonymiser, progress)
        .run(source_schema)
        .await;

    source.close().await;
    target.close().await;

    let (tables, warnings) = result?;
    let successful = tables.iter().all(|table| {
        !matches!(
            table.status,
            TableStatus::Failed | TableStatus::SkippedBySchemaFailure | TableStatus::SkippedByFailure
        )
    });

    Ok(CloningReport {
        status: match successful && warnings.is_empty() {
            true => CloningStatus::Success,
            false => CloningStatus::Warning,
        },
        successful,
        source: request.source.connection_string(),
        target: request.target.connection_string(),
        total_rows: tables.iter().map(|table| table.rows).sum(),
        tables,
        duration_seconds: started.elapsed().as_secs_f64(),
        warnings,
    })
}

struct Cloning<'a> {
    request: &'a CloningRequest,
    source: &'a mut Database,
    target: &'a mut Database,
    progress: &'a CloningProgress,
    dialects: Dialects,
    /// Whether the target is the source's engine, in a version that knows what the source's statements write.
    same_engine: bool,
    anonymiser: Option<Anonymiser>,
    reports: Vec<TableReport>,
    warnings: Vec<String>,
    /// The checks added once the rows are copied, which they might refuse otherwise: their table, name and
    /// expression in the target's SQL.
    checks: Vec<(String, String, String)>,
}

impl<'a> Cloning<'a> {
    fn new(
        request: &'a CloningRequest,
        source: &'a mut Database,
        target: &'a mut Database,
        anonymiser: Option<Anonymiser>,
        progress: &'a CloningProgress,
    ) -> Self {
        let dialects = Dialects {
            source: source.family(),
            target: target.family(),
            target_is_mariadb: target.driver() == Driver::Mariadb,
            target_takes_text_defaults: target.takes_text_defaults(),
        };
        // A table is made by the source's own statements in the same engine, unless the target is an older MySQL,
        // which may not know what they write, such as a collation of MySQL 8. PostgreSQL's are rebuilt from the
        // schema.
        let same_engine = request.source.driver == request.target.driver
            && dialects.source != Family::Postgres
            && match (source.mysql_version(), target.mysql_version()) {
                (Some(source), Some(target)) => target[..2] >= source[..2],
                _ => true,
            };

        Self {
            request,
            source,
            target,
            progress,
            dialects,
            same_engine,
            anonymiser,
            reports: Vec::new(),
            warnings: Vec::new(),
            checks: Vec::new(),
        }
    }

    /// A warning the page translates: a key of `cloning.warnings` and its parameters.
    fn warn(&mut self, key: &str, params: Json) {
        self.warnings
            .push(json!({ "key": format!("cloning.warnings.{key}"), "params": params }).to_string());
    }

    /// Why an expression isn't written in the target: it has no translation known to compute the same value there.
    fn not_portable(&self) -> Json {
        json!({ "key": "cloning.warnings.not_portable", "params": { "engine": self.request.target.driver.name() } })
    }

    fn check_cancelled(&self) -> Result<(), CloningError> {
        match self.progress.is_cancelled() {
            true => Err(CloningError::Cancelled),
            false => Ok(()),
        }
    }

    fn report(&mut self, name: &str, status: TableStatus, error: Option<String>) {
        self.reports.push(TableReport {
            name: name.to_owned(),
            status,
            rows: 0,
            expected_rows: None,
            error,
            duration_ms: 0,
        });
    }

    async fn run(mut self, mut source_schema: DatabaseSchema) -> Result<(Vec<TableReport>, Vec<String>), CloningError> {
        self.prepare_sessions().await;
        self.check_cancelled()?;

        self.fit_kinds_to_values(&mut source_schema).await?;

        let excluded: HashSet<&str> = self.request.excluded.iter().map(String::as_str).collect();
        let cascade = cascade_exclusions(&source_schema, &excluded);
        let mut cloned: Vec<&TableSchema> = Vec::new();

        for table in &source_schema.tables {
            match (
                excluded.contains(table.name.as_str()),
                cascade.contains(table.name.as_str()),
            ) {
                (true, _) => self.report(&table.name, TableStatus::SkippedByFlag, None),
                (false, true) => self.report(&table.name, TableStatus::SkippedByCascade, None),
                (false, false) => cloned.push(table),
            }
        }

        let cloned = dependency_order(cloned);

        self.progress.phase_started(Phase::Schema);

        let created = self.replicate_schema(&source_schema, &cloned).await?;
        let target_schema = DatabaseSchema::read(self.target).await?;
        let mut stopped = false;

        for (position, table) in cloned.iter().enumerate() {
            if !created.contains(table.name.as_str()) {
                // The schema stopped at a failure before this table.
                if !self.reports.iter().any(|report| report.name == table.name) {
                    self.report(&table.name, TableStatus::SkippedByFailure, None);
                }

                continue;
            }

            if stopped {
                self.report(&table.name, TableStatus::SkippedByFailure, None);
                continue;
            }

            self.check_cancelled()?;

            let Some(target_table) = target_schema.table(&table.name) else {
                self.report(&table.name, TableStatus::SkippedBySchemaFailure, None);
                continue;
            };

            let report = self.transfer(table, target_table, position + 1, cloned.len()).await?;

            stopped = report.status == TableStatus::Failed && self.request.options.break_on_failure;
            self.reports.push(report);
        }

        if !stopped {
            self.add_foreign_keys(&cloned, &created, &target_schema).await;
            self.add_checks(&created).await;
            self.check_cancelled()?;
            self.create_views(&source_schema.views).await;
            self.create_triggers(&source_schema.triggers, &created).await;
        }

        let order: HashMap<&str, usize> = source_schema
            .tables
            .iter()
            .enumerate()
            .map(|(index, table)| (table.name.as_str(), index))
            .collect();
        let mut reports = self.reports;

        reports.sort_by_key(|report| order.get(report.name.as_str()).copied().unwrap_or(usize::MAX));

        Ok((reports, self.warnings))
    }

    /// Give the columns whose values another engine wouldn't take in the type they declare the kind that holds them:
    /// an interval for the MySQL times that hold durations, bytes for the SQLite texts that hold blobs, and a text for the
    /// PostgreSQL numbers SQLite would round.
    async fn fit_kinds_to_values(&mut self, schema: &mut DatabaseSchema) -> Result<(), CloningError> {
        let request = self.request;
        let tables = schema
            .tables
            .iter_mut()
            .filter(|table| !request.excluded.contains(&table.name));

        match (self.dialects.source, self.dialects.target) {
            (Family::Mysql, Family::Postgres) => {
                for table in tables {
                    for column in table.columns.iter_mut().filter(|column| column.kind == Kind::Time) {
                        if self.source.holds_durations(&table.name, &column.name).await? {
                            column.kind = Kind::Duration;
                        }
                    }
                }
            }
            (Family::Postgres, Family::Sqlite) => {
                for table in tables {
                    for column in table
                        .columns
                        .iter_mut()
                        .filter(|column| column.kind == Kind::Decimal(None))
                    {
                        if self.source.holds_long_numbers(&table.name, &column.name).await? {
                            column.kind = Kind::Text;
                        }
                    }
                }
            }
            (Family::Sqlite, Family::Mysql | Family::Postgres) => {
                for table in tables {
                    let textual: Vec<usize> = table
                        .columns
                        .iter()
                        .enumerate()
                        .filter(|(_, column)| {
                            matches!(
                                column.kind,
                                Kind::Char(_) | Kind::Varchar(_) | Kind::Text | Kind::Json | Kind::Other
                            )
                        })
                        .map(|(index, _)| index)
                        .collect();
                    let names: Vec<&str> = textual
                        .iter()
                        .map(|index| table.columns[*index].name.as_str())
                        .collect();
                    let blobs = self.source.hold_blobs(&table.name, &names).await?;

                    for (index, holds_blobs) in textual.into_iter().zip(blobs) {
                        if holds_blobs {
                            table.columns[index].kind = Kind::Binary;
                        }
                    }
                }
            }
            _ => {}
        }

        self.fit_text_defaults(schema).await
    }

    /// MySQL before 8.0.13 takes no default on a text: a text column of another engine whose texts and default fit in
    /// 255 characters becomes a `varchar(255)`, which keeps its default.
    async fn fit_text_defaults(&mut self, schema: &mut DatabaseSchema) -> Result<(), CloningError> {
        if self.dialects.target != Family::Mysql
            || self.dialects.target_takes_text_defaults
            || self.dialects.same_family()
        {
            return Ok(());
        }

        let request = self.request;

        for table in schema
            .tables
            .iter_mut()
            .filter(|table| !request.excluded.contains(&table.name))
        {
            let candidates: Vec<usize> = table
                .columns
                .iter()
                .enumerate()
                .filter(|(_, column)| {
                    matches!(
                        column.kind,
                        Kind::Char(None) | Kind::Varchar(None) | Kind::Text | Kind::Other
                    ) && matches!(&column.default, Some(ColumnDefault::Text(text)) if text.chars().count() <= 255)
                })
                .map(|(index, _)| index)
                .collect();
            let names: Vec<&str> = candidates
                .iter()
                .map(|index| table.columns[*index].name.as_str())
                .collect();
            let lengths = self.source.longest_texts(&table.name, &names).await?;

            for (index, longest) in candidates.into_iter().zip(lengths) {
                if longest.unwrap_or(0) <= 255 {
                    table.columns[index].kind = Kind::Varchar(Some(255));
                }
            }
        }

        Ok(())
    }

    /// The settings of both sessions: dates in UTC, and on the target, faster writes and the foreign keys unchecked
    /// when the options say so. A setting the server refuses, such as one that needs a superuser, is skipped.
    async fn prepare_sessions(&mut self) {
        let source: &[&str] = match self.source.family() {
            Family::Mysql => &["set time_zone = '+00:00'"],
            Family::Postgres => &["set time zone 'UTC'", "set datestyle = 'ISO, YMD'"],
            Family::Sqlite => &[],
        };
        let mut target: Vec<&str> = match self.target.family() {
            // `||` joins texts in the expressions translated from the other engines: MySQL keeps it as `concat`.
            Family::Mysql => vec![
                "set time_zone = '+00:00'",
                "set foreign_key_checks = 0",
                "set session sql_mode = concat(@@session.sql_mode, ',PIPES_AS_CONCAT')",
            ],
            Family::Postgres => vec!["set time zone 'UTC'", "set synchronous_commit = off"],
            Family::Sqlite => vec!["pragma synchronous = off", "pragma foreign_keys = off"],
        };

        if self.request.options.disable_fk_checks && self.target.family() == Family::Postgres {
            target.push("set session_replication_role = replica");
        }

        for statement in source {
            let _ = self.source.execute(statement).await;
        }

        for statement in target {
            let _ = self.target.execute(statement).await;
        }
    }

    /// Make the tables in the target, or bring those it has closer to the source. Returns the tables whose rows can
    /// be copied.
    async fn replicate_schema(
        &mut self,
        source_schema: &DatabaseSchema,
        cloned: &[&TableSchema],
    ) -> Result<HashSet<String>, CloningError> {
        let target_schema = DatabaseSchema::read(self.target).await?;
        let dialects = self.dialects;
        let same_engine = self.same_engine;
        let mut created = HashSet::new();
        let mut used_index_names: HashSet<String> = target_schema
            .tables
            .iter()
            .flat_map(|table| table.indexes.iter().map(|index| index.name.clone()))
            .collect();

        if self.request.options.drop_unknown_tables {
            for table in &target_schema.tables {
                if source_schema.table(&table.name).is_none() {
                    self.statement(&dialects.drop_table(&table.name)).await;
                }
            }
        }

        if dialects.source == Family::Postgres && dialects.target == Family::Postgres {
            for user_type in &source_schema.types {
                if !target_schema
                    .types
                    .iter()
                    .any(|existing| existing.name == user_type.name)
                {
                    self.statement(&ddl::create_type(user_type)).await;
                }
            }
        }

        let cloned_names: HashSet<&str> = cloned.iter().map(|table| table.name.as_str()).collect();

        for table in cloned {
            self.check_cancelled()?;

            let made = match target_schema.table(&table.name) {
                Some(existing) => {
                    self.align_table(table, existing).await;
                    Ok(())
                }
                None if same_engine => self.copy_definition(table).await.map_err(|error| message(&error)),
                None => {
                    // SQLite takes its foreign keys in the table only: those to the tables of the copy.
                    let foreign_keys: Vec<_> = match dialects.target {
                        Family::Sqlite => table
                            .foreign_keys
                            .iter()
                            .filter(|key| {
                                cloned_names.contains(key.referenced_table.as_str())
                                    || target_schema.table(&key.referenced_table).is_some()
                            })
                            .collect(),
                        _ => Vec::new(),
                    };

                    let extras = self.extras(table);
                    let made = self.create_table(table, &foreign_keys, extras).await;

                    if made.is_ok() {
                        for column in dialects.refused_defaults(table) {
                            self.warn(
                                "default_skipped",
                                json!({ "table": table.name, "column": column, "engine": self.request.target.driver.name() }),
                            );
                        }

                        for index in dialects.create_indexes(table, &mut used_index_names) {
                            match index {
                                Ok(sql) => self.statement(&sql).await,
                                Err((name, skipped)) => self.warn_index_skipped(&table.name, &name, skipped),
                            }
                        }
                    }

                    made
                }
            };

            match made {
                Ok(()) => {
                    created.insert(table.name.clone());
                }
                Err(error) => {
                    self.report(&table.name, TableStatus::SkippedBySchemaFailure, Some(error));

                    if self.request.options.break_on_failure {
                        break;
                    }
                }
            }
        }

        Ok(created)
    }

    /// The generated columns and checks of a table, written for the target. Those it has no translation for are left
    /// out, with a warning: a generated column then holds the values of the source.
    fn extras(&mut self, table: &TableSchema) -> TableExtras {
        let translator = Translator::new(self.dialects.source, self.dialects.target);
        let mut extras = TableExtras::default();
        let mut checks = Vec::new();

        for column in &table.columns {
            if let Some(generated) = &column.generated {
                match translator.translate(&generated.expression) {
                    Ok(expression) => {
                        extras.generated.insert(column.name.clone(), expression);
                    }
                    Err(_) => {
                        let reason = self.not_portable();

                        self.generated_warning(&table.name, &column.name, reason);
                    }
                }
            }
        }

        for check in &table.checks {
            // MariaDB checks its json columns with `json_valid`: the json type of another engine checks them itself.
            if !self.dialects.same_family() && schema::json_valid_column(&check.expression).is_some() {
                continue;
            }

            match translator.translate(&check.expression) {
                Ok(expression) => checks.push((check.name.clone(), expression)),
                Err(_) => {
                    let reason = self.not_portable();

                    self.warn(
                        "check_skipped",
                        json!({ "table": table.name, "name": check.name, "reason": reason }),
                    );
                }
            }
        }

        checks.extend(
            table
                .columns
                .iter()
                .filter_map(|column| self.dialects.enum_check(&table.name, column)),
        );

        match self.dialects.target {
            Family::Sqlite => extras.checks = checks,
            _ => self.checks.extend(
                checks
                    .into_iter()
                    .map(|(name, expression)| (table.name.clone(), name, expression)),
            ),
        }

        extras
    }

    fn generated_warning(&mut self, table: &str, column: &str, reason: Json) {
        let key = match self.hides_values(table) {
            true => "generated_emptied",
            false => "generated_copied",
        };

        self.warn(key, json!({ "table": table, "column": column, "reason": reason }));
    }

    /// Whether the anonymisation changes values of the table: a generated column computed from them, its values
    /// copied as they are, would give them away.
    fn hides_values(&self, table: &str) -> bool {
        self.anonymiser
            .as_ref()
            .is_some_and(|anonymiser| anonymiser.transforms(table))
    }

    /// Create the table with its extras. A target that refuses them gets the table without its checks, then without
    /// computing its generated columns: what is left out is a warning, with the target's reason.
    async fn create_table(
        &mut self,
        table: &TableSchema,
        foreign_keys: &[&ForeignKeySchema],
        extras: TableExtras,
    ) -> Result<(), String> {
        let attempts = [
            Some(extras.clone()),
            (!extras.checks.is_empty()).then(|| TableExtras {
                checks: Vec::new(),
                ..extras.clone()
            }),
            (!extras.generated.is_empty()).then(TableExtras::default),
        ];
        let mut refusal: Option<String> = None;

        for attempt in attempts.into_iter().flatten() {
            let sql = self.dialects.create_table(table, foreign_keys, &attempt);

            match self.target.execute(&sql).await {
                Ok(()) => {
                    let reason = json!(refusal.unwrap_or_default());

                    if attempt.checks.is_empty() {
                        for (name, _) in &extras.checks {
                            self.warn(
                                "check_skipped",
                                json!({ "table": table.name, "name": name, "reason": reason }),
                            );
                        }
                    }

                    if attempt.generated.is_empty() {
                        for column in extras.generated.keys() {
                            self.generated_warning(&table.name, column, reason.clone());
                        }
                    }

                    return Ok(());
                }
                Err(error) => {
                    refusal.get_or_insert_with(|| message(&error));
                }
            }
        }

        Err(refusal.unwrap_or_default())
    }

    /// A table of the same engine is made by its own statements, which keep what the neutral schema doesn't hold:
    /// generated columns, checks, collations.
    async fn copy_definition(&mut self, table: &TableSchema) -> Result<(), sqlx::Error> {
        let statements: Vec<String> = match &mut *self.source {
            Database::Mysql { connection, .. } => {
                let sql = sqlx::AssertSqlSafe(format!("show create table {}", quote(Family::Mysql, &table.name)));
                let row: (String, String) = sqlx::query_as(sql).fetch_one(&mut *connection).await?;

                vec![row.1]
            }
            Database::Sqlite(connection) => {
                sqlx::query_scalar(
                    "select sql from sqlite_schema where tbl_name = ? and type in ('table', 'index') \
                     and sql is not null order by type = 'index'",
                )
                .bind(&table.name)
                .fetch_all(&mut *connection)
                .await?
            }
            Database::Postgres(_) => Vec::new(),
        };

        for statement in statements {
            self.target.execute(&statement).await?;
        }

        Ok(())
    }

    /// Bring a table the target has closer to the source, as the options say: a statement that fails is a warning.
    async fn align_table(&mut self, table: &TableSchema, existing: &TableSchema) {
        let dialects = self.dialects;

        if self.request.options.enforce_column_types {
            for column in table.stored_columns() {
                if existing.column(&column.name).is_none() {
                    self.statement(&dialects.add_column(table, column)).await;
                }
            }
        }

        if self.request.options.drop_extra_columns {
            for column in &existing.columns {
                if table.column(&column.name).is_none() {
                    self.statement(&dialects.drop_column(&table.name, &column.name)).await;
                }
            }
        }
    }

    fn warn_index_skipped(&mut self, table: &str, name: &str, skipped: IndexSkipped) {
        let key = match skipped {
            IndexSkipped::NotPortable => "cloning.warnings.not_portable",
            IndexSkipped::Expressions => "cloning.warnings.index_expressions",
            IndexSkipped::Partial => "cloning.warnings.partial_index",
        };
        let reason = json!({ "key": key, "params": { "engine": self.request.target.driver.name() } });

        self.warn(
            "index_skipped",
            json!({ "table": table, "name": name, "reason": reason }),
        );
    }

    async fn statement(&mut self, sql: &str) {
        if let Err(error) = self.target.execute(sql).await {
            self.warnings.push(format!("{}: {}", message(&error), sql));
        }
    }

    async fn transfer(
        &mut self,
        table: &TableSchema,
        target_table: &TableSchema,
        position: usize,
        count: usize,
    ) -> Result<TableReport, CloningError> {
        let started = Instant::now();
        let expected_rows = self.source.count(&table.name).await.ok();

        self.progress.table_started(&table.name, position, count, expected_rows);

        let hides_values = self.hides_values(&table.name);
        let shared: Vec<_> = copy::shared_columns(table, target_table)
            .into_iter()
            .filter(|(column, _)| !(hides_values && column.generated.is_some()))
            .collect();
        let columns: Vec<&str> = shared.iter().map(|(column, _)| column.name.as_str()).collect();
        let anonymiser = self
            .anonymiser
            .as_mut()
            .and_then(|anonymiser| anonymiser.rows(&table.name, &columns));
        let copied = copy::copy_table(
            self.source,
            self.target,
            table,
            target_table,
            &shared,
            anonymiser,
            self.progress,
        )
        .await;
        let (status, rows, error) = match copied {
            Ok(rows) => match copy::follow_sequences(self.target, target_table).await {
                Ok(()) => (TableStatus::Transferred, rows, None),
                Err(error) => {
                    self.warnings.push(format!("{}: {}", table.name, message(&error)));
                    (TableStatus::Transferred, rows, None)
                }
            },
            Err(CopyError::Cancelled) => return Err(CloningError::Cancelled),
            Err(CopyError::Failed(error)) => (TableStatus::Failed, 0, Some(error)),
        };

        Ok(TableReport {
            name: table.name.clone(),
            status,
            rows,
            expected_rows,
            error,
            duration_ms: started.elapsed().as_millis(),
        })
    }

    /// The foreign keys of the tables made by the cloning, once their rows are in: MySQL and PostgreSQL. SQLite and
    /// the tables copied by their own statements have them already.
    async fn add_foreign_keys(&mut self, cloned: &[&TableSchema], created: &HashSet<String>, target: &DatabaseSchema) {
        let dialects = self.dialects;
        let same_engine = self.same_engine;

        if dialects.target == Family::Sqlite || same_engine {
            return;
        }

        for table in cloned.iter().filter(|table| created.contains(&table.name)) {
            let existing = target.table(&table.name);

            for key in &table.foreign_keys {
                let has_it =
                    existing.is_some_and(|existing| existing.foreign_keys.iter().any(|other| other.name == key.name));

                if has_it || target.table(&key.referenced_table).is_none() {
                    continue;
                }

                self.statement(&dialects.add_foreign_key(&table.name, key)).await;
            }
        }
    }
}

impl Cloning<'_> {
    /// The checks of the tables made by the cloning, once their rows are in: MySQL and PostgreSQL.
    async fn add_checks(&mut self, created: &HashSet<String>) {
        for (table, name, expression) in std::mem::take(&mut self.checks) {
            if !created.contains(&table) {
                continue;
            }

            // MySQL before 8.0.16 would take the check without a word, and never enforce it. MariaDB's check of a json
            // column is MySQL's json type, which checks its values itself.
            if !self.target.enforces_checks() {
                if schema::json_valid_column(&expression).is_some() {
                    continue;
                }

                let reason = json!({
                    "key": "cloning.warnings.checks_ignored",
                    "params": { "engine": self.request.target.driver.name() },
                });

                self.warn(
                    "check_skipped",
                    json!({ "table": table, "name": name, "reason": reason }),
                );
                continue;
            }

            let sql = self.dialects.add_check(&table, &name, &expression);

            if let Err(error) = self.target.execute(&sql).await {
                self.warn(
                    "check_skipped",
                    json!({ "table": table, "name": name, "reason": message(&error) }),
                );
            }
        }
    }

    /// The views of the source, once their tables are in. A view may read another: those the target refuses are tried
    /// again as long as another one is made.
    async fn create_views(&mut self, views: &[ViewSchema]) {
        let translator = Translator::new(self.dialects.source, self.dialects.target);
        let mut pending = Vec::new();

        for view in views {
            match translator.translate(&view.query) {
                Ok(query) => pending.push((view, query, String::new())),
                Err(_) => {
                    let reason = self.not_portable();

                    self.warn("view_skipped", json!({ "name": view.name, "reason": reason }));
                }
            }
        }

        loop {
            let before = pending.len();
            let mut refused = Vec::new();

            for (view, query, _) in pending {
                if let Err(error) = self.create_view(view, &query).await {
                    refused.push((view, query, message(&error)));
                }
            }

            pending = refused;

            if pending.is_empty() || pending.len() == before {
                break;
            }
        }

        for (view, _, reason) in pending {
            self.warn("view_skipped", json!({ "name": view.name, "reason": reason }));
        }
    }

    async fn create_view(&mut self, view: &ViewSchema, query: &str) -> Result<(), sqlx::Error> {
        let target = self.dialects.target;
        let name = quote(target, &view.name);
        let columns = match view.columns.is_empty() {
            true => String::new(),
            false => format!(
                " ({})",
                view.columns
                    .iter()
                    .map(|column| quote(target, column))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let statements = match (target, view.materialized && self.dialects.same_family()) {
            (Family::Postgres, true) => vec![
                format!("drop materialized view if exists {name}"),
                format!("create materialized view {name}{columns} as {query}"),
            ],
            (Family::Sqlite, _) => vec![
                format!("drop view if exists {name}"),
                format!("create view {name}{columns} as {query}"),
            ],
            _ => vec![format!("create or replace view {name}{columns} as {query}")],
        };

        for statement in statements {
            self.target.execute(&statement).await?;
        }

        Ok(())
    }

    /// The triggers of the tables made by the cloning, once their rows are in, so that they don't run on the copy.
    /// Each engine writes them in its own language: an engine of another family takes those it has a translation of.
    async fn create_triggers(&mut self, triggers: &[TriggerSchema], created: &HashSet<String>) {
        for trigger in triggers.iter().filter(|trigger| created.contains(&trigger.table)) {
            let refused = match self.dialects.same_family() {
                true => self
                    .create_trigger(trigger)
                    .await
                    .err()
                    .map(|error| json!(message(&error))),
                false => match trigger::translate(trigger, self.dialects.source, self.dialects.target) {
                    Ok(translated) => self
                        .create_translated_triggers(&trigger.table, &translated)
                        .await
                        .err()
                        .map(|error| json!(message(&error))),
                    Err(NotPortable) => Some(json!({
                        "key": "cloning.warnings.trigger_not_portable",
                        "params": { "engine": self.request.target.driver.name() },
                    })),
                },
            };

            if let Some(reason) = refused {
                self.warn(
                    "trigger_skipped",
                    json!({ "table": trigger.table, "name": trigger.name, "reason": reason }),
                );
            }
        }
    }

    async fn create_translated_triggers(&mut self, table: &str, translated: &[Translated]) -> Result<(), sqlx::Error> {
        let target = self.dialects.target;

        for trigger in translated {
            let name = quote(target, &trigger.name);

            self.target
                .execute(&match target {
                    Family::Postgres => format!("drop trigger if exists {name} on {}", quote(target, table)),
                    _ => format!("drop trigger if exists {name}"),
                })
                .await?;

            for statement in &trigger.statements {
                self.target.execute(statement).await?;
            }
        }

        Ok(())
    }

    async fn create_trigger(&mut self, trigger: &TriggerSchema) -> Result<(), sqlx::Error> {
        let target = self.dialects.target;
        let name = quote(target, &trigger.name);

        self.target
            .execute(&match target {
                Family::Postgres => format!("drop trigger if exists {name} on {}", quote(target, &trigger.table)),
                _ => format!("drop trigger if exists {name}"),
            })
            .await?;

        // A MySQL trigger runs in the SQL mode it was made in.
        let sql_mode = trigger.sql_mode.as_deref().filter(|_| target == Family::Mysql);

        if let Some(sql_mode) = sql_mode {
            let _ = self.target.execute("set @opendb_sql_mode = @@session.sql_mode").await;
            let _ = self
                .target
                .execute(&format!("set session sql_mode = {}", literal(target, sql_mode)))
                .await;
        }

        let mut made = Ok(());

        for statement in &trigger.statements {
            made = self.target.execute(statement).await;

            if made.is_err() {
                break;
            }
        }

        if sql_mode.is_some() {
            let _ = self.target.execute("set session sql_mode = @opendb_sql_mode").await;
        }

        made
    }
}

fn message(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(database) => database.message().to_owned(),
        _ => error.to_string(),
    }
}

/// The tables whose foreign keys need a table left out, and so on: copied, they'd point to nothing.
fn cascade_exclusions<'a>(schema: &'a DatabaseSchema, excluded: &HashSet<&str>) -> HashSet<&'a str> {
    let mut left_out: HashSet<&str> = excluded.iter().copied().collect();
    let mut cascade = HashSet::new();
    let mut changed = true;

    while changed {
        changed = false;

        for table in &schema.tables {
            if left_out.contains(table.name.as_str()) {
                continue;
            }

            if table
                .foreign_keys
                .iter()
                .any(|key| key.referenced_table != table.name && left_out.contains(key.referenced_table.as_str()))
            {
                left_out.insert(&table.name);
                cascade.insert(table.name.as_str());
                changed = true;
            }
        }
    }

    cascade
}

/// The tables after those their foreign keys point to; those in a cycle come last, in their order.
pub(crate) fn dependency_order(tables: Vec<&TableSchema>) -> Vec<&TableSchema> {
    let names: HashSet<&str> = tables.iter().map(|table| table.name.as_str()).collect();
    let mut sorted: Vec<&TableSchema> = Vec::with_capacity(tables.len());
    let mut placed: HashSet<&str> = HashSet::new();
    let mut remaining = tables;

    loop {
        let (ready, waiting): (Vec<_>, Vec<_>) = remaining.into_iter().partition(|table| {
            table.foreign_keys.iter().all(|key| {
                key.referenced_table == table.name
                    || !names.contains(key.referenced_table.as_str())
                    || placed.contains(key.referenced_table.as_str())
            })
        });

        if ready.is_empty() {
            sorted.extend(waiting);
            break;
        }

        placed.extend(ready.iter().map(|table| table.name.as_str()));
        sorted.extend(ready);
        remaining = waiting;

        if remaining.is_empty() {
            break;
        }
    }

    sorted
}
