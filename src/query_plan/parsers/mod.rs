//! The output of EXPLAIN of each engine turned into a normalized plan. A step opendb does not know becomes an `other`
//! step named as the engine names it, without failing the conversion.

mod mysql;
mod mysql_v2;
mod postgres;
mod sqlite;

use std::collections::HashMap;

use serde_json::Value;

use crate::models::Driver;
use crate::query_plan::clauses::SqlClauses;
use crate::query_plan::message::Message;
use crate::query_plan::plan::{Classic, Condition, Plan, PlanNode, PlanOperation, round};

/// What the engine gives for the plan of a query, before any conversion.
#[derive(Clone, Debug, Default)]
pub struct ExplainOutput {
    /// The structured output of the engine: its JSON, or the lines of EXPLAIN QUERY PLAN for SQLite.
    pub raw: Value,
    /// The plan in its usual shape: the EXPLAIN table, or the text plan.
    pub classic: Classic,
    pub version: String,
    /// The rows of each table of the plan, estimated by the engine, when the plan does not give them itself.
    pub table_rows: HashMap<String, i64>,
}

/// Whether the JSON of MySQL is in the second version of its format.
pub fn mysql_v2_supports(raw: &Value) -> bool {
    mysql_v2::supports(raw)
}

/// The plan of the output, read by the parser of its engine, and for MySQL by the one of the version of its JSON.
pub fn parse(driver: Driver, output: &ExplainOutput, clauses: &SqlClauses) -> Plan {
    match driver {
        Driver::Mariadb => mysql::MySqlParser::new(clauses, true).parse(output),
        Driver::Mysql if mysql_v2::supports(&output.raw) => mysql_v2::parse(output, clauses),
        Driver::Mysql => mysql::MySqlParser::new(clauses, false).parse(output),
        Driver::Pgsql => postgres::PostgresParser::new(clauses, output).parse(output),
        Driver::Sqlite => sqlite::parse(output, clauses),
    }
}

/// The root added to every plan: the result of the query, which bears its total cost.
fn result_node(clauses: &SqlClauses, cost: Option<f64>, children: Vec<PlanNode>) -> PlanNode {
    let columns = clauses.select_list();

    PlanNode {
        subtitle: columns
            .as_ref()
            .map(|columns| Message::text(format!("SELECT {columns}"))),
        cost,
        self_cost: cost.map(|_| 0.0),
        condition: columns.map(|columns| Condition::new("query_plan.conditions.returned_columns", columns)),
        children,
        ..PlanNode::new(PlanOperation::Result)
    }
}

/// The major and minor version of a version text (« 8.0.36-0ubuntu » → « 8.0 »).
fn major_minor(version: &str) -> String {
    let numbers: Vec<&str> = version
        .split(|character: char| !character.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .take(2)
        .collect();

    match numbers.as_slice() {
        [major, minor] if version.starts_with(|character: char| character.is_ascii_digit()) => {
            format!("{major}.{minor}")
        }
        _ => version.to_owned(),
    }
}

/// A number of the plan, given as a number or as its text, rounded to two decimals.
fn float(value: Option<&Value>) -> Option<f64> {
    let number = match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }?;

    Some(round(number, 2))
}

fn int(value: Option<&Value>) -> Option<i64> {
    let number = match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }?;

    Some(number.round() as i64)
}

fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty() && text != "0",
        _ => false,
    }
}

/// The values of a list of the plan, or of the single value given in its place.
fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(|item| text(Some(item))).collect(),
        Some(other) => text(Some(other)).into_iter().collect(),
        None => Vec::new(),
    }
}

/// The own cost of a step: its cumulated cost less the one of the steps feeding it.
fn self_cost(cost: Option<f64>, children: &[PlanNode]) -> Option<f64> {
    let cost = cost?;
    let children: f64 = children.iter().map(|child| child.cost.unwrap_or(0.0)).sum();

    Some(round((cost - children).max(0.0), 2))
}

/// The badge of a read: covering, or full for want of an index.
fn read_badge(operation: PlanOperation, covering: bool, possible_keys: Option<&[String]>) -> Option<Message> {
    match () {
        () if covering => Some(Message::key("query_plan.badges.covering_index")),
        () if operation == PlanOperation::FullScan && possible_keys.is_some_and(|keys| !keys.is_empty()) => {
            Some(Message::key("query_plan.badges.no_usable_index"))
        }
        () if operation == PlanOperation::FullScan => Some(Message::key("query_plan.badges.no_index")),
        () => None,
    }
}

/// The condition shown for a key of a sort or a group, named by the key of its translation.
fn key_condition(label: &str, key: Option<&str>) -> Option<Condition> {
    key.filter(|key| !key.is_empty()).map(|key| Condition::new(label, key))
}

/// The output label of a group: one row per value of its key.
fn one_row_per(key: Option<&str>) -> Message {
    match key {
        Some(key) => Message::with(
            "query_plan.output.one_row_per",
            [("key", crate::query_plan::message::Param::text(key))],
        ),
        None => Message::key("query_plan.output.one_row_per_group"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_keeps_its_major_and_minor_numbers() {
        assert_eq!(major_minor("8.0.36-0ubuntu0.22.04.1"), "8.0");
        assert_eq!(major_minor("3.45.1"), "3.45");
        assert_eq!(major_minor("unknown"), "unknown");
    }
}
