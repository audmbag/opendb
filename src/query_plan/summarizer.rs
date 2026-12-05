//! The summary of the plan sent to the agent in place of the whole plan: short enough for a small local model to read
//! it without losing track, and precise enough (tables, columns, existing indexes) to suggest the right index. It is
//! written in English, like every instruction of the agent, which answers in the language of the interface.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::query_plan::PlanPayload;
use crate::query_plan::comparator::{AlertReference, Comparison};
use crate::query_plan::message::grouped;
use crate::query_plan::plan::{Alert, PlanNode, PlanOperation, Severity};

const TEMP_TABLE_RULE: &str = "An index only removes a GROUP BY temporary table when the GROUP BY columns lead the index and the filter allows it.";

struct Context<'a> {
    nodes: HashMap<&'a str, &'a PlanNode>,
    children: HashMap<&'a str, Vec<&'a str>>,
    has_sort: bool,
}

impl<'a> Context<'a> {
    fn new(nodes: &'a [PlanNode]) -> Self {
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();

        for node in nodes {
            if let Some(parent) = &node.parent_id {
                children.entry(parent).or_default().push(&node.id);
            }
        }

        Self {
            nodes: nodes.iter().map(|node| (node.id.as_str(), node)).collect(),
            children,
            has_sort: nodes.iter().any(|node| node.operation == PlanOperation::Sort),
        }
    }

    fn children_of(&self, node: &PlanNode) -> Vec<&'a PlanNode> {
        self.children
            .get(node.id.as_str())
            .into_iter()
            .flatten()
            .map(|id| self.nodes[id])
            .collect()
    }

    fn parent_of(&self, node: &PlanNode) -> Option<&'a PlanNode> {
        node.parent_id
            .as_deref()
            .and_then(|parent| self.nodes.get(parent).copied())
    }

    /// The steps in the order they run: each step after the ones feeding it.
    fn execution_order(&self, id: &'a str) -> Vec<&'a str> {
        let mut order: Vec<&str> = self
            .children
            .get(id)
            .into_iter()
            .flatten()
            .flat_map(|child| self.execution_order(child))
            .collect();

        order.push(id);

        order
    }

    fn input_rows(&self, node: &PlanNode) -> Option<i64> {
        let children = self.children_of(node);

        if children.is_empty() {
            return None;
        }

        children.iter().map(|child| child.estimated_rows).sum()
    }
}

pub fn summarize(plan_id: &str, plan: &PlanPayload) -> Value {
    let context = Context::new(&plan.nodes);
    let order = plan
        .nodes
        .first()
        .map(|root| context.execution_order(&root.id))
        .unwrap_or_default();
    let steps: Vec<String> = order
        .iter()
        .filter_map(|id| step(context.nodes[id], &context))
        .enumerate()
        .map(|(index, step)| format!("{}. {step}", index + 1))
        .collect();

    let mut alerts: Vec<(Severity, Value)> = Vec::new();

    for id in &order {
        let node = context.nodes[id];

        for alert in &node.alerts {
            let mut summary = json!({
                "code": alert.code,
                "severity": alert.severity,
                "table": alert.table,
                "columns": alert.columns,
                "message": alert_message(alert, node, &context),
            });

            if let Some(status) = &alert.status {
                summary["status"] = json!(status);
            }

            alerts.push((alert.severity, summary));
        }
    }

    alerts.sort_by_key(|(severity, _)| *severity != Severity::Danger);

    let alerts: Vec<Value> = alerts.into_iter().map(|(_, alert)| alert).collect();
    let existing_indexes: serde_json::Map<String, Value> = plan
        .indexes
        .iter()
        .map(|(table, described)| {
            let indexes: Vec<String> = described
                .indexes
                .iter()
                .map(|index| format!("{} ({})", index.name, index.columns.join(", ")))
                .collect();

            (table.clone(), json!(indexes))
        })
        .collect();

    let instructions = instructions(plan.comparison.is_some(), &alerts);

    json!({
        "success": true,
        "planId": plan_id,
        "driver": plan.driver,
        "totalCost": plan.totals.cost,
        "steps": steps,
        "alerts": alerts,
        "existingIndexes": existing_indexes,
        "comparison": plan.comparison.as_ref().map(comparison),
        "instructions": instructions,
    })
}

/// A sentence for each useful step, with its figures. The hash tables and the limits without a sort are left out.
fn step(node: &PlanNode, context: &Context) -> Option<String> {
    let table = node.table.clone().unwrap_or_default();
    let has = |code: &str| node.has_alert_code(code);
    let share = share(node);
    let condition = node.condition.as_ref().map(|condition| condition.value.clone());
    let label = node.label.english();
    let subtitle = node.subtitle.as_ref().map(|subtitle| subtitle.english());
    let parent = context.parent_of(node);
    let input_rows = context.input_rows(node);
    let by = |prefix: &str| {
        condition
            .as_ref()
            .map_or_else(String::new, |condition| format!("{prefix}{condition}"))
    };

    Some(match node.operation {
        PlanOperation::FullScan if has("JOIN_WITHOUT_INDEX") => {
            format!(
                "Full scan of {table} for each row of the join{}{share}",
                rows_read(node)
            )
        }
        PlanOperation::FullScan if has("FULL_SCAN") => {
            let kept = match (node.estimated_rows, &condition) {
                (Some(estimated), _) if Some(estimated) != node.rows_examined => {
                    format!(", {} kept{}", rows(estimated), by(" by the filter "))
                }
                (_, Some(condition)) => format!(", filter {condition}"),
                _ => String::new(),
            };

            format!("Full scan of {table}{}{kept}{share}", rows_read(node))
        }
        PlanOperation::FullScan if parent.is_some_and(|parent| parent.operation == PlanOperation::Hash) => format!(
            "Full scan of {table}{} to build a hash table{}",
            node.rows_examined
                .map_or_else(String::new, |examined| format!(" ({} rows)", rows(examined))),
            if share.is_empty() {
                " (normal)".to_owned()
            } else {
                format!("{}, normal)", &share[..share.len() - 1])
            }
        ),
        PlanOperation::FullScan => format!(
            "Full scan of {table}{}{share}",
            node.rows_examined
                .map_or_else(String::new, |examined| format!(" ({} rows, no filter)", rows(examined)))
        ),
        PlanOperation::IndexFullScan
        | PlanOperation::RangeScan
        | PlanOperation::IndexLookup
        | PlanOperation::UniqueLookup => format!(
            "{label}{}{} of {table}{}{share}",
            node.index
                .as_ref()
                .map_or_else(String::new, |index| format!(" on the index {index}")),
            if is_covering(node) { " (covering index)" } else { "" },
            rows_read(node)
        ),
        PlanOperation::Hash => return None,
        PlanOperation::Limit if context.has_sort => format!(
            "Limit to the first {} rows",
            condition
                .clone()
                .or_else(|| node.estimated_rows.map(|rows| rows.to_string()))
                .unwrap_or_default()
        ),
        PlanOperation::Limit => return None,
        PlanOperation::Group => format!(
            "Grouping{}{}{share}",
            by(" by "),
            if has("TEMP_TABLE") { " in a temporary table" } else { "" }
        ),
        PlanOperation::Sort => format!(
            "Sort{}{}{share}",
            input_rows.map_or_else(String::new, |input| format!(" of {} rows", rows(input))),
            by(" by ")
        ),
        PlanOperation::NestedLoop | PlanOperation::HashJoin | PlanOperation::MergeJoin => {
            format!("{label}{}{share}", by(" on "))
        }
        PlanOperation::Distinct => format!(
            "Deduplication{}{share}",
            if has("TEMP_TABLE") { " in a temporary table" } else { "" }
        ),
        PlanOperation::Subquery => format!(
            "Subquery{}{}{share}",
            subtitle.map_or_else(String::new, |subtitle| format!(" {subtitle}")),
            if has("DEPENDENT_SUBQUERY") {
                ", computed again for each row"
            } else {
                ""
            }
        ),
        PlanOperation::Result => return result_step(node, context),
        _ => format!(
            "{label}{}{share}",
            subtitle.map_or_else(String::new, |subtitle| format!(": {subtitle}"))
        ),
    })
}

/// The result is only told when no other step tells the number of rows returned (a group).
fn result_step(node: &PlanNode, context: &Context) -> Option<String> {
    match context.children_of(node).as_slice() {
        [child] => child
            .output_label
            .as_ref()
            .map(|label| format!("Result: {}", label.english())),
        _ => None,
    }
}

/// Whether a read finds every column in its index, said by its badge.
fn is_covering(node: &PlanNode) -> bool {
    node.badge.as_ref().and_then(|badge| badge.translation_key()) == Some("query_plan.badges.covering_index")
}

fn alert_message(alert: &Alert, node: &PlanNode, context: &Context) -> String {
    let table = alert.table.as_deref().unwrap_or("?");
    let columns = alert.columns.join(", ");

    match alert.code.as_str() {
        "FULL_SCAN" => format!(
            "Full scan of {table}{}",
            if columns.is_empty() {
                " with a filter".to_owned()
            } else {
                format!(" to filter on {columns}")
            }
        ),
        "JOIN_WITHOUT_INDEX" => format!(
            "Join without index on {table}{}",
            if columns.is_empty() {
                String::new()
            } else {
                format!(" ({columns})")
            }
        ),
        "TEMP_TABLE" => format!(
            "Temporary table for {}{}",
            if node.operation == PlanOperation::Distinct {
                "DISTINCT"
            } else {
                "GROUP BY"
            },
            if columns.is_empty() {
                String::new()
            } else {
                format!(" {columns}")
            }
        ),
        "FILESORT" | "SORT" => format!(
            "Sort{}{}",
            context
                .input_rows(node)
                .map_or_else(String::new, |input| format!(" of {} rows", rows(input))),
            if columns.is_empty() {
                " without index".to_owned()
            } else {
                format!(" on {columns}")
            }
        ),
        "DEPENDENT_SUBQUERY" => format!(
            "Subquery computed again for each row{}",
            alert
                .table
                .as_ref()
                .map_or_else(String::new, |table| format!(" of {table}"))
        ),
        "LARGE_ESTIMATE" => format!(
            "{} rows read through the index {} of {table}",
            rows(node.rows_examined.unwrap_or(0)),
            node.index.as_deref().unwrap_or_default()
        ),
        _ => alert.message.english(),
    }
}

fn comparison(comparison: &Comparison) -> Value {
    let describe = |alerts: &[AlertReference]| -> Vec<String> {
        alerts
            .iter()
            .map(|alert| match &alert.table {
                Some(table) => format!("{} on {table}", alert.code),
                None => alert.code.clone(),
            })
            .collect()
    };

    json!({
        "previousPlanId": comparison.previous_plan_id,
        "costBefore": comparison.cost_before,
        "costAfter": comparison.cost_after,
        "costChange": comparison.cost_change.map(|change| format!(
            "{}{}%",
            if change < 0.0 { '-' } else { '+' },
            grouped(change.abs() * 100.0, 0)
        )),
        "rowsReadBefore": comparison.rows_read_before,
        "rowsReadAfter": comparison.rows_read_after,
        "resolvedAlerts": describe(&comparison.resolved_alerts),
        "remainingAlerts": describe(&comparison.remaining_alerts),
        "newAlerts": describe(&comparison.new_alerts),
    })
}

fn instructions(compared: bool, alerts: &[Value]) -> String {
    let group_temporary_table = alerts.iter().any(|alert| {
        alert["code"] == "TEMP_TABLE"
            && alert["message"]
                .as_str()
                .is_some_and(|message| message.contains("GROUP BY"))
    });

    let instructions = match () {
        () if compared => {
            "Compare with the previous plan: say what was resolved and what remains, with the numbers. Do not claim that \
             a remaining alert is gone."
        }
        () if alerts.is_empty() => {
            "Explain the plan from these steps. No alert: do not suggest an index without a reason."
        }
        () => {
            "Explain the plan from these steps. Suggest concrete indexes (CREATE INDEX) for the alerts, without creating \
             them yourself, and never an index already listed in existingIndexes."
        }
    };

    if group_temporary_table {
        format!("{instructions} {TEMP_TABLE_RULE}")
    } else {
        instructions.to_owned()
    }
}

fn share(node: &PlanNode) -> String {
    match node.cost_share {
        Some(share) if share > 0.0 => format!(" ({}% of the cost)", grouped(share * 100.0, 0)),
        _ => String::new(),
    }
}

fn rows_read(node: &PlanNode) -> String {
    node.rows_examined
        .map_or_else(String::new, |examined| format!(": {} rows read", rows(examined)))
}

fn rows(rows: i64) -> String {
    format!("~{}", grouped(rows as f64, 0))
}
