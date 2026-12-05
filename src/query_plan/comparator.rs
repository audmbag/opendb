//! A plan compared to the previous plan of the same query in the conversation: each step receives the matching step of
//! before, each alert its status, and the plan the figures before and after.

use serde::{Deserialize, Serialize};

use crate::query_plan::message::{Message, Param};
use crate::query_plan::plan::{Alert, Before, Plan, PlanNode, Totals, round};

/// An alert named by its code and its table, the same alert from a plan to the next.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertReference {
    pub code: String,
    pub table: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub previous_plan_id: String,
    pub cost_before: Option<f64>,
    pub cost_after: Option<f64>,
    pub cost_change: Option<f64>,
    pub rows_read_before: i64,
    pub rows_read_after: i64,
    pub resolved_alerts: Vec<AlertReference>,
    pub remaining_alerts: Vec<AlertReference>,
    pub new_alerts: Vec<AlertReference>,
}

pub fn compare(
    plan: &mut Plan,
    previous_plan_id: &str,
    previous_totals: &Totals,
    previous_nodes: &[PlanNode],
) -> Comparison {
    match_nodes(plan, previous_nodes);

    let previous_alerts = references(previous_nodes.iter().flat_map(|node| node.alerts.iter()));
    let current_alerts = references(plan.alerts());

    for node in &mut plan.nodes {
        for alert in &mut node.alerts {
            let remaining = previous_alerts.contains(&reference(alert));

            alert.status = Some(if remaining { "remaining" } else { "new" }.to_owned());

            if remaining {
                alert.message = Message::with(
                    "query_plan.alerts.still_present",
                    [("alert", Param::message(alert.message.clone()))],
                );
            }
        }
    }

    let cost_before = previous_totals.cost;
    let cost_after = plan.total_cost();

    Comparison {
        previous_plan_id: previous_plan_id.to_owned(),
        cost_before,
        cost_after,
        cost_change: match (cost_before, cost_after) {
            (Some(before), Some(after)) if before > 0.0 => Some(round((after - before) / before, 2)),
            _ => None,
        },
        rows_read_before: previous_totals.rows_read,
        rows_read_after: plan.rows_read(),
        resolved_alerts: previous_alerts
            .iter()
            .filter(|alert| !current_alerts.contains(alert))
            .cloned()
            .collect(),
        remaining_alerts: current_alerts
            .iter()
            .filter(|alert| previous_alerts.contains(alert))
            .cloned()
            .collect(),
        new_alerts: current_alerts
            .iter()
            .filter(|alert| !previous_alerts.contains(alert))
            .cloned()
            .collect(),
    }
}

/// A read matches the read of the same table, another step the first step of the same operation.
fn match_nodes(plan: &mut Plan, previous_nodes: &[PlanNode]) {
    let mut used: Vec<&str> = Vec::new();

    for node in &mut plan.nodes {
        let Some(found) = previous_nodes
            .iter()
            .find(|candidate| !used.contains(&candidate.id.as_str()) && corresponds(node, candidate))
        else {
            continue;
        };

        used.push(&found.id);

        let children: Vec<&PlanNode> = previous_nodes
            .iter()
            .filter(|candidate| candidate.parent_id.as_deref() == Some(found.id.as_str()))
            .collect();

        node.before = Some(Before {
            label: found.label.clone(),
            rows_examined: found.rows_examined,
            estimated_rows: found.estimated_rows,
            input_rows: if children.is_empty() {
                None
            } else {
                children.iter().map(|child| child.estimated_rows).sum()
            },
            cost: found.cost,
            self_cost: found.self_cost,
        });
    }
}

fn corresponds(node: &PlanNode, candidate: &PlanNode) -> bool {
    if node.operation.is_read() {
        return candidate.operation.is_read() && candidate.table == node.table;
    }

    candidate.operation == node.operation
        && (node.table.is_none() || candidate.table.is_none() || candidate.table == node.table)
}

/// The alerts by code and table, each one once, in the order they come.
fn references<'a>(alerts: impl Iterator<Item = &'a Alert>) -> Vec<AlertReference> {
    let mut references: Vec<AlertReference> = Vec::new();

    for alert in alerts {
        let found = reference(alert);

        if !references.contains(&found) {
            references.push(found);
        }
    }

    references
}

fn reference(alert: &Alert) -> AlertReference {
    AlertReference {
        code: alert.code.clone(),
        table: alert.table.clone(),
    }
}
