//! The alerts of a normalized plan, with their fixed codes, the table and the columns concerned: what lets the agent
//! suggest the right index.

use std::collections::HashMap;

use crate::query_plan::clauses::SqlClauses;
use crate::query_plan::message::Message;
use crate::query_plan::plan::{Alert, Plan, PlanNode, PlanOperation, Severity};

/// Beyond it, a read through an index still examines too many rows.
pub const LARGE_ESTIMATE_ROWS: i64 = 100_000;

/// The columns and the indexes of a table of the plan, read when the plan is computed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableIndexes {
    pub columns: Vec<String>,
    pub indexes: Vec<TableIndex>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TableIndex {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
}

pub fn detect(plan: &mut Plan, clauses: &SqlClauses, tables: &HashMap<String, TableIndexes>) {
    for index in 0..plan.nodes.len() {
        if plan.nodes[index].table.is_none() {
            plan.nodes[index].table = key_table(plan, index, clauses, tables);
        }
    }

    for index in 0..plan.nodes.len() {
        let alerts = alerts(plan, index, clauses, tables);

        plan.nodes[index].alerts = alerts;
    }
}

fn alerts(plan: &mut Plan, index: usize, clauses: &SqlClauses, tables: &HashMap<String, TableIndexes>) -> Vec<Alert> {
    let mut alerts = Vec::new();
    let driver = plan.driver;
    let node = &plan.nodes[index];
    let key = node.facts.key.clone().unwrap_or_default();

    if node.operation == PlanOperation::FullScan {
        let parent = plan.parent(index);
        let inner_of_loop = parent.is_some_and(|parent| {
            parent.operation == PlanOperation::NestedLoop && parent.child_indexes.first() != Some(&index)
        });

        if node.facts.join_buffer || inner_of_loop {
            let condition = node.facts.join_condition.clone().unwrap_or_default();

            alerts.push(alert(
                "JOIN_WITHOUT_INDEX",
                Severity::Danger,
                node.table.clone(),
                columns(&condition, node, clauses, tables),
            ));
        }

        if let Some(filter) = node.facts.filter.clone() {
            let columns = columns(&filter, node, clauses, tables);

            if !columns.is_empty() || node.facts.exact_filter {
                alerts.push(alert("FULL_SCAN", Severity::Danger, node.table.clone(), columns));
            } else {
                let node = &mut plan.nodes[index];

                node.facts.filter = None;
                node.condition = None;
            }
        }
    }

    let node = &plan.nodes[index];

    if node.operation.is_index_read() && node.rows_examined.is_some_and(|rows| rows > LARGE_ESTIMATE_ROWS) {
        alerts.push(alert("LARGE_ESTIMATE", Severity::Warn, node.table.clone(), Vec::new()));
    }

    if matches!(node.operation, PlanOperation::Group | PlanOperation::Distinct) && node.facts.temporary == Some(true) {
        alerts.push(alert(
            "TEMP_TABLE",
            Severity::Warn,
            node.table.clone(),
            columns(&key, node, clauses, tables),
        ));
    }

    if matches!(node.operation, PlanOperation::Sort | PlanOperation::Group) && node.facts.filesort == Some(true) {
        alerts.push(alert(
            if matches!(driver, "mysql" | "mariadb") {
                "FILESORT"
            } else {
                "SORT"
            },
            Severity::Warn,
            node.table.clone(),
            columns(&key, node, clauses, tables),
        ));
    }

    if node.operation == PlanOperation::Subquery && node.facts.dependent {
        let table = node.table.clone().or_else(|| first_read_table(plan, index));

        alerts.push(alert("DEPENDENT_SUBQUERY", Severity::Warn, table, Vec::new()));
    }

    alerts
}

/// The message of an alert is named by its code in the translations.
fn alert(code: &str, severity: Severity, table: Option<String>, columns: Vec<String>) -> Alert {
    Alert {
        code: code.to_owned(),
        severity,
        message: Message::key(&format!("query_plan.alerts.{code}")),
        table,
        columns,
        status: None,
    }
}

/// The columns of the table of the step an expression names: without prefix, or with the prefix of this table.
fn columns(
    expression: &str,
    node: &PlanNode,
    clauses: &SqlClauses,
    tables: &HashMap<String, TableIndexes>,
) -> Vec<String> {
    let table = node.table.as_deref();
    let known: Vec<String> = table
        .and_then(|table| tables.get(table))
        .map(|described| described.columns.iter().map(|column| column.to_lowercase()).collect())
        .unwrap_or_default();
    let alias = node.facts.alias.as_deref().or(table).unwrap_or_default().to_lowercase();
    let mut columns: Vec<String> = Vec::new();

    for reference in SqlClauses::column_references(expression) {
        if let Some(qualifier) = reference.table.as_deref()
            && qualifier.to_lowercase() != alias
            && clauses.table_for(Some(qualifier)).as_deref() != table
            && Some(qualifier) != table
        {
            continue;
        }

        if !known.is_empty() && !known.contains(&reference.column.to_lowercase()) {
            continue;
        }

        if !columns.contains(&reference.column) {
            columns.push(reference.column);
        }
    }

    columns
}

/// The table of a group or a sort: the one the prefix of the key designates, otherwise the table read below that holds
/// the columns of the key.
fn key_table(
    plan: &Plan,
    index: usize,
    clauses: &SqlClauses,
    tables: &HashMap<String, TableIndexes>,
) -> Option<String> {
    let node = &plan.nodes[index];

    if !matches!(
        node.operation,
        PlanOperation::Group | PlanOperation::Sort | PlanOperation::Distinct | PlanOperation::Hash
    ) {
        return None;
    }

    let references = SqlClauses::column_references(node.facts.key.as_deref().unwrap_or_default());

    if let Some(table) = references
        .iter()
        .find_map(|reference| reference.table.as_deref())
        .and_then(|qualifier| clauses.table_for(Some(qualifier)))
    {
        return Some(table);
    }

    let mut read_tables: Vec<String> = Vec::new();

    for descendant in plan.descendants(index) {
        let descendant = &plan.nodes[descendant];

        if descendant.operation.is_read()
            && let Some(table) = &descendant.table
            && !read_tables.contains(table)
        {
            read_tables.push(table.clone());
        }
    }

    if read_tables.len() <= 1 {
        return read_tables.into_iter().next();
    }

    let columns: Vec<String> = references
        .iter()
        .map(|reference| reference.column.to_lowercase())
        .collect();

    read_tables.into_iter().find(|table| {
        let known: Vec<String> = tables
            .get(table)
            .map(|described| described.columns.iter().map(|column| column.to_lowercase()).collect())
            .unwrap_or_default();

        !columns.is_empty() && columns.iter().all(|column| known.contains(column))
    })
}

fn first_read_table(plan: &Plan, index: usize) -> Option<String> {
    plan.descendants(index)
        .into_iter()
        .map(|descendant| &plan.nodes[descendant])
        .find(|descendant| descendant.operation.is_read())
        .and_then(|descendant| descendant.table.clone())
}
