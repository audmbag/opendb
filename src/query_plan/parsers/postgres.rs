//! The plan of PostgreSQL given by EXPLAIN (FORMAT JSON): a tree of Plan / Plans whose Total Cost includes the one of
//! the children.

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::query_plan::clauses::SqlClauses;
use crate::query_plan::message::Message;
use crate::query_plan::parsers::{ExplainOutput, float, int, key_condition, result_node, self_cost, strings, text};
use crate::query_plan::plan::{Condition, Facts, Plan, PlanNode, PlanOperation};

type Step = Map<String, Value>;

pub struct PostgresParser<'a> {
    clauses: &'a SqlClauses,
    table_rows: HashMap<String, i64>,
}

impl<'a> PostgresParser<'a> {
    pub fn new(clauses: &'a SqlClauses, output: &ExplainOutput) -> Self {
        Self {
            clauses,
            table_rows: output.table_rows.clone(),
        }
    }

    pub fn parse(&self, output: &ExplainOutput) -> Plan {
        let empty = Map::new();
        let step = output
            .raw
            .get(0)
            .and_then(|plan| plan.get("Plan"))
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let top = self.node(step);
        let major: String = output.version.chars().take_while(char::is_ascii_digit).collect();

        Plan::new(
            "pgsql",
            format!(
                "PostgreSQL {}",
                if major.is_empty() {
                    output.version.as_str()
                } else {
                    major.as_str()
                }
            ),
            "PostgreSQL",
            true,
            result_node(self.clauses, top.cost, vec![top]),
            output.classic.clone(),
            output.raw.clone(),
        )
    }

    fn node(&self, step: &Step) -> PlanNode {
        let kind = text(step.get("Node Type")).unwrap_or_else(|| "?".to_owned());
        let plans: Vec<&Step> = step
            .get("Plans")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .collect();

        if kind == "Bitmap Heap Scan" {
            return self.bitmap_heap_scan(step, &plans);
        }

        let children: Vec<PlanNode> = plans.iter().map(|child| self.child(child)).collect();
        let cost = float(step.get("Total Cost"));
        let rows = int(step.get("Plan Rows"));
        let own = self_cost(cost, &children);

        match kind.as_str() {
            "Seq Scan" | "Index Scan" | "Index Only Scan" => self.scan(step, &kind, children),
            "Nested Loop" | "Hash Join" | "Merge Join" => self.join(step, &kind, children),
            "Hash" => {
                let table = first_table(&children);

                PlanNode {
                    subtitle: table.clone().map(Message::Text),
                    table,
                    estimated_rows: rows,
                    cost,
                    self_cost: own,
                    children,
                    ..PlanNode::new(PlanOperation::Hash)
                }
            }
            "Aggregate" | "HashAggregate" | "GroupAggregate" => {
                let strategy =
                    text(step.get("Strategy")).or_else(|| (kind == "HashAggregate").then(|| "Hashed".to_owned()));
                let mut node = self.keyed(
                    PlanOperation::Group,
                    "query_plan.conditions.group_key",
                    keys(step.get("Group Key")),
                    step,
                    children,
                    Facts {
                        strategy,
                        ..Facts::default()
                    },
                );

                node.subtitle = node
                    .facts
                    .key
                    .as_ref()
                    .map(|key| Message::text(format!("GROUP BY {key}")));

                node
            }
            "Sort" | "Incremental Sort" => self.keyed(
                PlanOperation::Sort,
                "query_plan.conditions.sort_key",
                keys(step.get("Sort Key")),
                step,
                children,
                Facts {
                    filesort: Some(true),
                    ..Facts::default()
                },
            ),
            "Unique" => PlanNode {
                estimated_rows: rows,
                cost,
                self_cost: own,
                children,
                ..PlanNode::new(PlanOperation::Distinct)
            },
            "Limit" => {
                let limit = self.clauses.limit().or(rows);
                let shown = limit.map_or_else(String::new, |limit| limit.to_string());

                PlanNode {
                    subtitle: Some(Message::text(format!("LIMIT {shown}"))),
                    estimated_rows: rows,
                    cost,
                    self_cost: own,
                    condition: Some(Condition::new("query_plan.conditions.row_count", shown)),
                    facts: Facts {
                        limit,
                        ..Facts::default()
                    },
                    children,
                    ..PlanNode::new(PlanOperation::Limit)
                }
            }
            "Subquery Scan" => PlanNode {
                subtitle: text(step.get("Alias")).map(Message::Text),
                estimated_rows: rows,
                cost,
                self_cost: own,
                condition: filter_condition(step),
                children,
                ..PlanNode::new(PlanOperation::Subquery)
            },
            "Materialize" | "CTE Scan" => PlanNode {
                subtitle: text(step.get("CTE Name")).map(Message::Text),
                estimated_rows: rows,
                cost,
                self_cost: own,
                condition: filter_condition(step),
                children,
                ..PlanNode::new(PlanOperation::Materialize)
            },
            "Append" | "Merge Append" => PlanNode {
                estimated_rows: rows,
                cost,
                self_cost: own,
                children,
                ..PlanNode::new(PlanOperation::Union)
            },
            _ => {
                let relation = text(step.get("Relation Name"));

                PlanNode {
                    subtitle: relation.clone().map(Message::Text),
                    table: relation,
                    estimated_rows: rows,
                    cost,
                    self_cost: own,
                    condition: filter_condition(step),
                    children,
                    ..PlanNode::other(kind)
                }
            }
        }
    }

    /// A sub-plan (SubPlan, InitPlan) is shown as a subquery. A SubPlan that is not hashed runs again for each row.
    fn child(&self, step: &Step) -> PlanNode {
        let node = self.node(step);
        let relationship = text(step.get("Parent Relationship"));

        let Some(relationship) =
            relationship.filter(|relationship| relationship == "SubPlan" || relationship == "InitPlan")
        else {
            return node;
        };

        let name = text(step.get("Subplan Name")).unwrap_or_else(|| relationship.clone());

        PlanNode {
            subtitle: Some(Message::text(name.clone())),
            estimated_rows: node.estimated_rows,
            cost: node.cost,
            self_cost: Some(0.0),
            facts: Facts {
                dependent: relationship == "SubPlan" && !name.starts_with("hashed"),
                ..Facts::default()
            },
            children: vec![node],
            ..PlanNode::new(PlanOperation::Subquery)
        }
    }

    /// A read of a table. The plan only gives the rows kept after the filter: for a full scan, the rows examined come
    /// from the statistics of the table.
    fn scan(&self, step: &Step, kind: &str, children: Vec<PlanNode>) -> PlanNode {
        let table = text(step.get("Relation Name")).unwrap_or_else(|| "?".to_owned());
        let index_condition = text(step.get("Index Cond"));
        let operation = match () {
            () if kind == "Seq Scan" => PlanOperation::FullScan,
            () if index_condition.as_deref().is_some_and(is_equality) => PlanOperation::IndexLookup,
            () => PlanOperation::RangeScan,
        };
        let rows = int(step.get("Plan Rows"));
        let cost = float(step.get("Total Cost"));
        let filter = text(step.get("Filter")).map(|filter| SqlClauses::unwrap(&filter));
        let covering = kind == "Index Only Scan";

        PlanNode {
            subtitle: Some(Message::text(table.clone())),
            table: Some(table.clone()),
            index: text(step.get("Index Name")),
            badge: match () {
                () if covering => Some(Message::key("query_plan.badges.covering_index")),
                () if operation == PlanOperation::FullScan && filter.is_some() => {
                    Some(Message::key("query_plan.badges.no_usable_index"))
                }
                () => None,
            },
            rows_examined: if operation == PlanOperation::FullScan {
                self.table_rows.get(&table).copied().or(rows)
            } else {
                rows
            },
            estimated_rows: rows,
            cost,
            self_cost: self_cost(cost, &children),
            condition: match (&filter, &index_condition) {
                (Some(filter), _) => Some(Condition::new("query_plan.conditions.filter", filter.clone())),
                (None, Some(condition)) => Some(Condition::new(
                    "query_plan.conditions.index_condition",
                    SqlClauses::unwrap(condition),
                )),
                (None, None) => None,
            },
            facts: Facts {
                access_type: Some(kind.to_owned()),
                alias: text(step.get("Alias")).or(Some(table)),
                filter,
                exact_filter: true,
                covering,
                index_condition,
                ..Facts::default()
            },
            children,
            ..PlanNode::new(operation)
        }
    }

    /// A Bitmap Heap Scan reads the table at the places its Bitmap Index Scan found, which is folded into it.
    fn bitmap_heap_scan(&self, step: &Step, plans: &[&Step]) -> PlanNode {
        let is_index_scan = |plan: &&&Step| text(plan.get("Node Type")).as_deref() == Some("Bitmap Index Scan");
        let index_scan = plans.iter().find(is_index_scan);
        let others: Vec<PlanNode> = plans
            .iter()
            .filter(|plan| !is_index_scan(plan))
            .map(|plan| self.child(plan))
            .collect();
        let mut folded = step.clone();

        folded.insert(
            "Index Name".to_owned(),
            index_scan
                .and_then(|scan| scan.get("Index Name"))
                .cloned()
                .unwrap_or(Value::Null),
        );
        folded.insert(
            "Index Cond".to_owned(),
            step.get("Recheck Cond").cloned().unwrap_or(Value::Null),
        );

        let mut node = self.scan(&folded, "Bitmap Heap Scan", others);

        node.operation = PlanOperation::RangeScan;
        node.label = PlanOperation::RangeScan.label();
        node.rows_examined = index_scan
            .and_then(|scan| int(scan.get("Plan Rows")))
            .or(node.rows_examined);

        node
    }

    fn join(&self, step: &Step, kind: &str, mut children: Vec<PlanNode>) -> PlanNode {
        let condition = text(step.get("Hash Cond"))
            .or_else(|| text(step.get("Merge Cond")))
            .or_else(|| text(step.get("Join Filter")))
            .map(|condition| SqlClauses::unwrap(&condition))
            .or_else(|| inner_index_condition(&children));
        let cost = float(step.get("Total Cost"));

        for inner in children.iter_mut().skip(1) {
            if inner.facts.join_condition.is_none() {
                inner.facts.join_condition = condition.clone();
            }
        }

        PlanNode {
            subtitle: condition.clone().map(Message::Text),
            estimated_rows: int(step.get("Plan Rows")),
            cost,
            self_cost: self_cost(cost, &children),
            condition: condition.map(|condition| Condition::new("query_plan.conditions.join_condition", condition)),
            facts: Facts {
                join_type: text(step.get("Join Type")),
                ..Facts::default()
            },
            children,
            ..PlanNode::new(match kind {
                "Hash Join" => PlanOperation::HashJoin,
                "Merge Join" => PlanOperation::MergeJoin,
                _ => PlanOperation::NestedLoop,
            })
        }
    }

    /// A step defined by a key (sort, group).
    fn keyed(
        &self,
        operation: PlanOperation,
        label: &str,
        key: Option<String>,
        step: &Step,
        children: Vec<PlanNode>,
        facts: Facts,
    ) -> PlanNode {
        let cost = float(step.get("Total Cost"));

        PlanNode {
            subtitle: key.clone().map(Message::Text),
            table: self.key_table(key.as_deref()),
            estimated_rows: int(step.get("Plan Rows")),
            cost,
            self_cost: self_cost(cost, &children),
            condition: key_condition(label, key.as_deref()),
            facts: Facts { key, ..facts },
            children,
            ..PlanNode::new(operation)
        }
    }

    fn key_table(&self, key: Option<&str>) -> Option<String> {
        let qualifier = SqlClauses::column_references(key?)
            .into_iter()
            .find_map(|reference| reference.table)?;

        self.clauses.table_for(Some(&qualifier))
    }
}

fn keys(keys: Option<&Value>) -> Option<String> {
    let keys = strings(keys.filter(|keys| keys.is_array()));

    (!keys.is_empty()).then(|| keys.join(", "))
}

fn filter_condition(step: &Step) -> Option<Condition> {
    text(step.get("Filter")).map(|filter| Condition::new("query_plan.conditions.filter", SqlClauses::unwrap(&filter)))
}

/// In a nested loop, the join is often the index condition of the inner table.
fn inner_index_condition(children: &[PlanNode]) -> Option<String> {
    children
        .get(1)?
        .facts
        .index_condition
        .as_deref()
        .map(SqlClauses::unwrap)
}

/// An index condition comparing only by equality designates precise values, not a range.
fn is_equality(condition: &str) -> bool {
    let upper = condition.to_uppercase();
    let words = |word: &str| {
        upper
            .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
            .any(|part| part == word)
    };

    condition.contains('=')
        && !condition.contains(['<', '>'])
        && !condition.contains("~~")
        && !words("ANY")
        && !words("IS")
}

fn first_table(children: &[PlanNode]) -> Option<String> {
    children.iter().find_map(|child| child.table.clone())
}
