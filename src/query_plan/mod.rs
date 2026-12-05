//! The execution plans of the queries the agent analyses: computed by the engine without running the query, turned into
//! the same steps for every engine, flagged with alerts, compared to the previous plan of the same query in the
//! conversation, then stored as they are, so that the page never computes them again. The agent reads a summary of it.

pub mod alerts;
pub mod clauses;
pub mod comparator;
pub mod engine;
pub mod explainer;
pub mod fingerprint;
#[cfg(test)]
mod fixture_tests;
pub mod message;
pub mod parsers;
pub mod plan;
pub mod summarizer;

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use laravel::db::sqlx;
use laravel::model::create;
use laravel::str::{Ulid, Uuid};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::english::message;
use crate::ai::tools::{guards, statement};
use crate::cloning::connection::Database;
use crate::cloning::schema::DatabaseSchema;
use crate::models::{Driver, QueryPlan};
use crate::query_plan::alerts::{TableIndex, TableIndexes};
use crate::query_plan::clauses::SqlClauses;
use crate::query_plan::comparator::Comparison;
use crate::query_plan::parsers::ExplainOutput;
use crate::query_plan::plan::{Classic, PlanNode, Totals};

static LEADING_COMMENTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^(?:\s+|--[^\n]*(?:\n|$)|/\*.*?\*/)+").expect("the pattern is valid"));
static EXPLAIN_ANALYZE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^EXPLAIN\s+(?:\([^)]*\bANALY[SZ]E\b|ANALY[SZ]E\b)").expect("the pattern is valid")
});
static EXPLAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^EXPLAIN\s+(?:QUERY\s+PLAN\s+|FORMAT\s*=\s*\w+\s+|\([^)]*\)\s*|EXTENDED\s+|PARTITIONS\s+)*")
        .expect("the pattern is valid")
});

/// Why a plan could not be computed, with the code the page and the agent read.
#[derive(Debug, PartialEq, Eq)]
pub struct PlanError {
    pub code: &'static str,
    pub message: String,
}

impl PlanError {
    pub const NOT_SELECT: &str = "not_select";
    pub const SYNTAX_ERROR: &str = "syntax_error";
    pub const UNKNOWN_TABLE: &str = "unknown_table";
    pub const HIDDEN_TABLE: &str = "hidden_table";
    pub const OTHER: &str = "other";

    /// The project has no database to reach, or it could not be reached.
    pub fn no_database(message: impl Into<String>) -> Self {
        Self::new(Self::OTHER, message)
    }

    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The error as the agent and the page read it.
    pub fn to_json(&self) -> Value {
        json!({ "success": false, "error": self.code, "message": self.message })
    }
}

/// The indexes of a table, as the plan keeps them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IndexList {
    pub indexes: Vec<TableIndex>,
}

/// The plan as it is stored, and as the page shows it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPayload {
    pub driver: String,
    pub driver_label: String,
    pub has_costs: bool,
    pub totals: Totals,
    pub nodes: Vec<PlanNode>,
    pub classic: Classic,
    pub raw: Value,
    /// The query as the agent wrote it, its parameters named.
    pub query: String,
    pub bindings: Value,
    /// The indexes of the tables of the plan when it was computed.
    #[serde(default)]
    pub indexes: BTreeMap<String, IndexList>,
    pub previous: Option<PreviousPlan>,
    pub comparison: Option<Comparison>,
}

/// The previous plan of the same query in the conversation, to show both versions side by side.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviousPlan {
    pub plan_id: String,
    pub created_at: Value,
    pub totals: Totals,
    pub nodes: Vec<PlanNode>,
    pub classic: Classic,
    pub raw: Value,
    #[serde(default)]
    pub indexes: BTreeMap<String, IndexList>,
}

/// What the agent asked a plan for: a project, the conversation if any, the query and its parameters.
pub struct PlanRequest<'a> {
    pub project_id: Ulid,
    pub conversation_id: Option<Uuid>,
    pub sql: &'a str,
    pub bindings: Option<&'a Value>,
    pub hidden_tables: &'a [String],
}

/// Compute the plan of a SELECT without running it, and store it as it is.
pub async fn explain(
    database: &mut Database,
    schema: &DatabaseSchema,
    request: PlanRequest<'_>,
) -> Result<QueryPlan, PlanError> {
    let driver = database.driver();
    let sql = explainable(request.sql)?;
    let query = BoundQuery::new(&sql, request.bindings).map_err(|error| PlanError::new(PlanError::OTHER, error))?;

    guards::assert_select(&query, driver).map_err(|error| PlanError::new(PlanError::NOT_SELECT, error))?;
    guards::assert_query_allowed(query.text(), request.hidden_tables)
        .map_err(|error| PlanError::new(PlanError::HIDDEN_TABLE, error))?;

    let output = engine::explain(database, &query).await.map_err(query_error)?;
    let fingerprint = fingerprint::of(query.text(), &request.project_id.to_string());
    let previous = match request.conversation_id {
        Some(conversation_id) => QueryPlan::latest(conversation_id, &fingerprint)
            .await
            .map_err(|error| PlanError::new(PlanError::OTHER, error.to_string()))?
            .and_then(|previous| PreviousPlan::of(&previous)),
        None => None,
    };
    let payload = analyze(driver, &output, &query, request.bindings, Some(schema), previous);

    create!(QueryPlan {
        conversation_id: request.conversation_id,
        project_id: request.project_id,
        fingerprint,
        payload: laravel::db::Json(serde_json::to_value(&payload).unwrap_or_default()),
    })
    .await
    .map_err(|error| PlanError::new(PlanError::OTHER, error.to_string()))
}

/// The plan of the output of EXPLAIN normalized, flagged with its alerts, compared to the previous plan of the same
/// query and explained, as it is stored.
pub fn analyze(
    driver: Driver,
    output: &ExplainOutput,
    query: &BoundQuery,
    bindings: Option<&Value>,
    schema: Option<&DatabaseSchema>,
    previous: Option<PreviousPlan>,
) -> PlanPayload {
    let clauses = SqlClauses::new(query.text(), guards::statement(query, driver).as_ref());
    let mut plan = parsers::parse(driver, output, &clauses);
    let mut read_tables = plan.tables();

    for table in clauses.table_names() {
        if !read_tables.contains(&table) {
            read_tables.push(table);
        }
    }

    let tables = schema
        .map(|schema| table_indexes(schema, &read_tables))
        .unwrap_or_default();

    alerts::detect(&mut plan, &clauses, &tables);

    let comparison = previous
        .as_ref()
        .map(|previous| comparator::compare(&mut plan, &previous.plan_id, &previous.totals, &previous.nodes));
    let bindings = bindings_of(bindings);

    explainer::explain(&mut plan, &bindings);

    let plan_tables = plan.tables();

    PlanPayload {
        driver: plan.driver.to_owned(),
        driver_label: plan.driver_label.clone(),
        has_costs: plan.has_costs,
        totals: plan.totals(),
        nodes: plan.nodes,
        classic: plan.classic,
        raw: plan.raw,
        query: query.text().to_owned(),
        bindings: Value::Object(bindings),
        indexes: tables
            .into_iter()
            .filter(|(table, _)| plan_tables.contains(table))
            .map(|(table, described)| {
                (
                    table,
                    IndexList {
                        indexes: described.indexes,
                    },
                )
            })
            .collect(),
        previous,
        comparison,
    }
}

impl PreviousPlan {
    /// A stored plan, as the next plan of the same query keeps it.
    pub fn of(plan: &QueryPlan) -> Option<Self> {
        let payload: PlanPayload = serde_json::from_value((*plan.payload).clone()).ok()?;

        Some(Self {
            plan_id: plan.id.to_string(),
            created_at: serde_json::to_value(plan.created_at).unwrap_or(Value::Null),
            totals: payload.totals,
            nodes: payload.nodes,
            classic: payload.classic,
            raw: payload.raw,
            indexes: payload.indexes,
        })
    }

    /// A plan analysed just before, named by the given id.
    pub fn from_payload(plan_id: &str, payload: PlanPayload) -> Self {
        Self {
            plan_id: plan_id.to_owned(),
            created_at: Value::Null,
            totals: payload.totals,
            nodes: payload.nodes,
            classic: payload.classic,
            raw: payload.raw,
            indexes: payload.indexes,
        }
    }
}

/// The summary of a stored plan, sent to the agent in place of the whole plan.
pub fn summarize(plan: &QueryPlan) -> Value {
    match serde_json::from_value::<PlanPayload>((*plan.payload).clone()) {
        Ok(payload) => summarizer::summarize(&plan.id.to_string(), &payload),
        Err(error) => PlanError::new(PlanError::OTHER, error.to_string()).to_json(),
    }
}

/// The SELECT of an EXPLAIN the agent wrote itself, which the plan writes on its own; EXPLAIN ANALYZE, which runs the
/// query, is refused.
fn explainable(sql: &str) -> Result<String, PlanError> {
    let sql = LEADING_COMMENTS.replace(sql, "");

    if EXPLAIN_ANALYZE.is_match(&sql) {
        return Err(PlanError::new(
            PlanError::NOT_SELECT,
            message("database.guards.explain_analyze", &[]),
        ));
    }

    Ok(EXPLAIN.replace(&sql, "").into_owned())
}

/// The parameters as the agent gave them, by name, or by their position when it gave a list.
fn bindings_of(bindings: Option<&Value>) -> Map<String, Value> {
    match bindings {
        Some(Value::Object(bindings)) => bindings.clone(),
        Some(Value::Array(values)) => values
            .iter()
            .enumerate()
            .map(|(position, value)| (position.to_string(), value.clone()))
            .collect(),
        _ => Map::new(),
    }
}

/// The columns and the indexes of the tables of the plan, out of the schema read for the answer, the primary key first.
fn table_indexes(schema: &DatabaseSchema, tables: &[String]) -> HashMap<String, TableIndexes> {
    tables
        .iter()
        .filter_map(|name| {
            let table = schema.table(name)?;
            let mut indexes: Vec<TableIndex> = Vec::new();

            if !table.primary_key.is_empty() {
                indexes.push(TableIndex {
                    name: "primary".to_owned(),
                    columns: table.primary_key.clone(),
                    unique: true,
                    primary: true,
                });
            }

            indexes.extend(table.indexes.iter().map(|index| TableIndex {
                name: index.name.clone(),
                columns: index.columns.clone(),
                unique: index.unique,
                primary: false,
            }));

            Some((
                name.clone(),
                TableIndexes {
                    columns: table.columns.iter().map(|column| column.name.clone()).collect(),
                    indexes,
                },
            ))
        })
        .collect()
}

/// The error of the engine, sorted so that the page and the agent know what to correct.
fn query_error(error: sqlx::Error) -> PlanError {
    let text = statement::error_message(&error);
    let code = match &error {
        sqlx::Error::Database(database) => database.code().map(|code| code.into_owned()),
        _ => None,
    };
    let code = code.as_deref().unwrap_or_default();

    let kind = match () {
        () if matches!(code, "42S02" | "42P01") || text.contains("no such table") => PlanError::UNKNOWN_TABLE,
        () if matches!(code, "42000" | "42601" | "42S22" | "42703")
            || text.contains("syntax error")
            || text.contains("no such column") =>
        {
            PlanError::SYNTAX_ERROR
        }
        () => PlanError::OTHER,
    };

    PlanError::new(kind, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explain_written_by_the_agent_gives_its_select_and_explain_analyze_is_refused() {
        assert_eq!(
            explainable("-- slow\nEXPLAIN FORMAT=JSON SELECT * FROM orders").unwrap(),
            "SELECT * FROM orders"
        );
        assert_eq!(explainable("explain (costs off) select 1").unwrap(), "select 1");
        assert_eq!(
            explainable("EXPLAIN ANALYZE DELETE FROM orders").unwrap_err().code,
            PlanError::NOT_SELECT
        );
        assert_eq!(
            explainable("explain (analyse, format json) select 1").unwrap_err().code,
            PlanError::NOT_SELECT
        );
    }
}
