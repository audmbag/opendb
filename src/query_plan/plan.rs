//! A normalized execution plan: the same steps for every engine, the root always being the result of the query.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::query_plan::message::Message;

/// The steps of a normalized plan, common to every engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanOperation {
    Result,
    FullScan,
    IndexFullScan,
    RangeScan,
    IndexLookup,
    UniqueLookup,
    NestedLoop,
    HashJoin,
    MergeJoin,
    Hash,
    Group,
    Sort,
    Distinct,
    Limit,
    Subquery,
    Materialize,
    Union,
    #[serde(other)]
    Other,
}

impl PlanOperation {
    pub fn value(self) -> &'static str {
        match self {
            Self::Result => "result",
            Self::FullScan => "full_scan",
            Self::IndexFullScan => "index_full_scan",
            Self::RangeScan => "range_scan",
            Self::IndexLookup => "index_lookup",
            Self::UniqueLookup => "unique_lookup",
            Self::NestedLoop => "nested_loop",
            Self::HashJoin => "hash_join",
            Self::MergeJoin => "merge_join",
            Self::Hash => "hash",
            Self::Group => "group",
            Self::Sort => "sort",
            Self::Distinct => "distinct",
            Self::Limit => "limit",
            Self::Subquery => "subquery",
            Self::Materialize => "materialize",
            Self::Union => "union",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> Message {
        Message::key(&format!("query_plan.operations.{}", self.value()))
    }

    /// A read of the rows of a table, directly or through an index.
    pub fn is_read(self) -> bool {
        matches!(
            self,
            Self::FullScan | Self::IndexFullScan | Self::RangeScan | Self::IndexLookup | Self::UniqueLookup
        )
    }

    pub fn is_index_read(self) -> bool {
        self.is_read() && self != Self::FullScan
    }
}

/// What the engine says of a step, for the alerts and the explanations. Never saved: the page reads the sentences made
/// out of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub access_type: Option<String>,
    pub alias: Option<String>,
    /// The indexes the engine could have used, when it names them.
    pub possible_keys: Option<Vec<String>>,
    pub filter: Option<String>,
    /// Whether the filter is the one the engine applies, rather than the WHERE of the query.
    pub exact_filter: bool,
    pub filtered: Option<f64>,
    pub join_condition: Option<String>,
    pub join_buffer: bool,
    pub index_condition: Option<String>,
    /// The key of a sort or a group.
    pub key: Option<String>,
    pub temporary: Option<bool>,
    pub filesort: Option<bool>,
    pub covering: bool,
    pub dependent: bool,
    pub limit: Option<i64>,
    pub strategy: Option<String>,
    pub join_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    pub label: Message,
    pub value: String,
}

impl Condition {
    pub fn new(label: &str, value: impl Into<String>) -> Self {
        Self {
            label: Message::key(label),
            value: value.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Danger,
    Warn,
}

/// An alert of a step, with its fixed code, its table and its columns: what lets the agent suggest the right index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub code: String,
    pub severity: Severity,
    pub message: Message,
    pub table: Option<String>,
    pub columns: Vec<String>,
    /// In a comparison, whether the alert was already in the previous plan (`remaining`) or not (`new`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// A line of the detail panel of a step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Detail {
    pub label: Message,
    pub value: Message,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mono: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
}

/// The figures of the matching step of the previous plan of the same query.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Before {
    pub label: Message,
    pub rows_examined: Option<i64>,
    pub estimated_rows: Option<i64>,
    pub input_rows: Option<i64>,
    pub cost: Option<f64>,
    pub self_cost: Option<f64>,
}

/// A step of the plan. The parsers fill it with what the engine says of the step; the alerts, the explanation, the
/// details and the comparison are added afterwards, on the whole plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub operation: PlanOperation,
    pub label: Message,
    pub subtitle: Option<Message>,
    pub table: Option<String>,
    pub index: Option<String>,
    pub badge: Option<Message>,
    /// The rows read by a step that reads a table.
    pub rows_examined: Option<i64>,
    /// The rows sent to the parent step, none when the engine does not estimate them.
    pub estimated_rows: Option<i64>,
    /// Shown on the edge to the parent when the rows are not estimated (« 1 row per product_id »).
    pub output_label: Option<Message>,
    pub cost: Option<f64>,
    pub self_cost: Option<f64>,
    pub cost_share: Option<f64>,
    pub condition: Option<Condition>,
    #[serde(default)]
    pub explanation: Vec<Message>,
    #[serde(default)]
    pub alerts: Vec<Alert>,
    #[serde(default)]
    pub details: Vec<Detail>,
    pub before: Option<Before>,
    #[serde(skip)]
    pub facts: Facts,
    /// The steps feeding this one, in the order they run, until the plan lays them flat.
    #[serde(skip)]
    pub children: Vec<PlanNode>,
    #[serde(skip)]
    pub child_indexes: Vec<usize>,
    #[serde(skip)]
    pub parent_index: Option<usize>,
}

impl PlanNode {
    pub fn new(operation: PlanOperation) -> Self {
        Self {
            id: String::new(),
            parent_id: None,
            operation,
            label: operation.label(),
            subtitle: None,
            table: None,
            index: None,
            badge: None,
            rows_examined: None,
            estimated_rows: None,
            output_label: None,
            cost: None,
            self_cost: None,
            cost_share: None,
            condition: None,
            explanation: Vec::new(),
            alerts: Vec::new(),
            details: Vec::new(),
            before: None,
            facts: Facts::default(),
            children: Vec::new(),
            child_indexes: Vec::new(),
            parent_index: None,
        }
    }

    /// A step opendb does not know, named as the engine names it.
    pub fn other(label: impl Into<String>) -> Self {
        Self {
            label: Message::Text(label.into()),
            ..Self::new(PlanOperation::Other)
        }
    }

    pub fn has_alert(&self, severity: Severity) -> bool {
        self.alerts.iter().any(|alert| alert.severity == severity)
    }

    pub fn has_alert_code(&self, code: &str) -> bool {
        self.alerts.iter().any(|alert| alert.code == code)
    }
}

/// The plan as the engine writes it out of the tree: the EXPLAIN table, or the text plan of PostgreSQL.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Classic {
    pub columns: Option<Vec<String>>,
    pub rows: Option<Vec<Vec<Value>>>,
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertCounts {
    pub danger: usize,
    pub warn: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub cost: Option<f64>,
    pub rows_read: i64,
    pub alerts: AlertCounts,
}

/// A normalized plan: the steps laid flat, the root first and each step before the ones under it.
#[derive(Debug)]
pub struct Plan {
    /// The engine as opendb names it: mysql, mariadb, pgsql or sqlite.
    pub driver: &'static str,
    pub driver_label: String,
    /// The name of the engine in the sentences (« MySQL reads the rows… »).
    pub engine: &'static str,
    pub has_costs: bool,
    pub nodes: Vec<PlanNode>,
    pub classic: Classic,
    pub raw: Value,
}

impl Plan {
    pub fn new(
        driver: &'static str,
        driver_label: String,
        engine: &'static str,
        has_costs: bool,
        root: PlanNode,
        classic: Classic,
        raw: Value,
    ) -> Self {
        let mut plan = Self {
            driver,
            driver_label,
            engine,
            has_costs,
            nodes: Vec::new(),
            classic,
            raw,
        };

        plan.flatten(root, None);

        let total = plan.total_cost();

        for node in &mut plan.nodes {
            node.cost_share = match (total, node.self_cost) {
                (Some(total), Some(cost)) if total > 0.0 && node.operation != PlanOperation::Result => {
                    Some(round(cost / total, 3))
                }
                _ => None,
            };
        }

        plan
    }

    fn flatten(&mut self, mut node: PlanNode, parent: Option<usize>) {
        let index = self.nodes.len();
        let children = std::mem::take(&mut node.children);

        node.id = format!("n{}", index + 1);
        node.parent_id = parent.map(|parent| self.nodes[parent].id.clone());
        node.parent_index = parent;
        self.nodes.push(node);

        if let Some(parent) = parent {
            self.nodes[parent].child_indexes.push(index);
        }

        for child in children {
            self.flatten(child, Some(index));
        }
    }

    pub fn parent(&self, index: usize) -> Option<&PlanNode> {
        self.nodes[index].parent_index.map(|parent| &self.nodes[parent])
    }

    /// Every step under this one, in the order of the tree.
    pub fn descendants(&self, index: usize) -> Vec<usize> {
        self.nodes[index]
            .child_indexes
            .iter()
            .flat_map(|&child| std::iter::once(child).chain(self.descendants(child)))
            .collect()
    }

    /// The rows the step receives from the steps feeding it, when all of them estimate it.
    pub fn input_rows(&self, index: usize) -> Option<i64> {
        let children = &self.nodes[index].child_indexes;

        if children.is_empty() {
            return None;
        }

        children.iter().map(|&child| self.nodes[child].estimated_rows).sum()
    }

    pub fn total_cost(&self) -> Option<f64> {
        if self.has_costs {
            self.nodes.first().and_then(|root| root.cost)
        } else {
            None
        }
    }

    /// The rows examined by the reads of tables, added up.
    pub fn rows_read(&self) -> i64 {
        self.nodes
            .iter()
            .filter(|node| node.operation.is_read())
            .map(|node| node.rows_examined.unwrap_or(0))
            .sum()
    }

    /// The real tables the plan reads, without the derived ones.
    pub fn tables(&self) -> Vec<String> {
        let mut tables: Vec<String> = Vec::new();

        for table in self.nodes.iter().filter_map(|node| node.table.as_ref()) {
            if !table.starts_with('<') && !tables.contains(table) {
                tables.push(table.clone());
            }
        }

        tables
    }

    pub fn alerts(&self) -> impl Iterator<Item = &Alert> {
        self.nodes.iter().flat_map(|node| node.alerts.iter())
    }

    pub fn totals(&self) -> Totals {
        Totals {
            cost: self.total_cost(),
            rows_read: self.rows_read(),
            alerts: alert_counts(self.alerts()),
        }
    }
}

pub fn alert_counts<'a>(alerts: impl Iterator<Item = &'a Alert>) -> AlertCounts {
    alerts.fold(AlertCounts::default(), |mut counts, alert| {
        match alert.severity {
            Severity::Danger => counts.danger += 1,
            Severity::Warn => counts.warn += 1,
        }

        counts
    })
}

/// A number rounded to the given decimals.
pub fn round(number: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);

    (number * factor).round() / factor
}
