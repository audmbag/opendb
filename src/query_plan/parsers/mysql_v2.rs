//! The plan of MySQL 8.3 and later when explain_json_format_version is 2: a tree of operations (operation, access_type,
//! inputs) with a cumulated cost (estimated_total_cost) and the rows produced (estimated_rows) on each node.

use serde_json::{Map, Value};

use crate::query_plan::clauses::SqlClauses;
use crate::query_plan::message::Message;
use crate::query_plan::parsers::{
    ExplainOutput, flag, float, int, key_condition, major_minor, read_badge, result_node, self_cost, strings, text,
};
use crate::query_plan::plan::{Condition, Facts, Plan, PlanNode, PlanOperation};

type Raw = Map<String, Value>;

/// The plan is in this version when its root describes an operation rather than a query_block.
pub fn supports(raw: &Value) -> bool {
    raw.as_object().is_some_and(|raw| {
        !raw.contains_key("query_block") && (raw.contains_key("operation") || raw.contains_key("json_schema_version"))
    })
}

pub fn parse(output: &ExplainOutput, clauses: &SqlClauses) -> Plan {
    let empty = Map::new();
    let parser = MySqlV2Parser { clauses };
    let top = parser.node(output.raw.as_object().unwrap_or(&empty));

    Plan::new(
        "mysql",
        format!("MySQL {}", major_minor(&output.version)),
        "MySQL",
        true,
        result_node(clauses, top.cost, vec![top]),
        output.classic.clone(),
        output.raw.clone(),
    )
}

struct MySqlV2Parser<'a> {
    clauses: &'a SqlClauses,
}

impl MySqlV2Parser<'_> {
    fn node(&self, raw: &Raw) -> PlanNode {
        let children: Vec<PlanNode> = raw
            .get("inputs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .map(|input| self.node(input))
            .collect();
        let operation_text = text(raw.get("operation")).unwrap_or_default();
        let cost = float(raw.get("estimated_total_cost"));
        let rows = int(raw.get("estimated_rows"));
        let own = self_cost(cost, &children);
        let access_type = text(raw.get("access_type"));

        match access_type.as_deref() {
            Some("table") => self.read(raw, PlanOperation::FullScan, children),
            Some("index") => self.read(
                raw,
                index_operation(text(raw.get("index_access_type")).as_deref().unwrap_or_default()),
                children,
            ),
            Some("filter") => self.filter(raw, children),
            Some("join") => self.join(raw, children),
            Some("aggregate" | "temp_table_aggregate") => self.group(raw, children),
            Some("sort") => {
                let key = fields(raw.get("sort_fields")).or_else(|| self.clauses.order_by());

                PlanNode {
                    subtitle: key.clone().map(Message::Text),
                    estimated_rows: rows,
                    cost,
                    self_cost: own,
                    condition: key_condition("query_plan.conditions.sort_key", key.as_deref()),
                    facts: Facts {
                        filesort: Some(true),
                        key,
                        ..Facts::default()
                    },
                    children,
                    ..PlanNode::new(PlanOperation::Sort)
                }
            }
            Some("limit") => {
                let limit = text(raw.get("limit"));

                PlanNode {
                    subtitle: limit.as_ref().map(|limit| Message::text(format!("LIMIT {limit}"))),
                    estimated_rows: rows,
                    cost,
                    self_cost: own,
                    condition: limit
                        .clone()
                        .map(|limit| Condition::new("query_plan.conditions.row_count", limit)),
                    facts: Facts {
                        limit: int(raw.get("limit")),
                        ..Facts::default()
                    },
                    children,
                    ..PlanNode::new(PlanOperation::Limit)
                }
            }
            Some("materialize" | "temp_table") => PlanNode {
                subtitle: text(raw.get("table_name")).map(Message::Text),
                estimated_rows: rows,
                cost,
                self_cost: own,
                facts: Facts {
                    temporary: Some(true),
                    ..Facts::default()
                },
                children,
                ..PlanNode::new(PlanOperation::Materialize)
            },
            Some("union" | "append") => PlanNode {
                estimated_rows: rows,
                cost,
                self_cost: own,
                children,
                ..PlanNode::new(PlanOperation::Union)
            },
            Some("stream") if children.len() == 1 => children.into_iter().next().expect("there is one input"),
            Some("stream") => PlanNode {
                estimated_rows: rows,
                cost,
                children,
                ..PlanNode::other(operation_text)
            },
            _ if operation_text.starts_with("Remove duplicates") => PlanNode {
                estimated_rows: rows,
                cost,
                self_cost: own,
                facts: Facts {
                    temporary: Some(operation_text.contains("temporary")),
                    ..Facts::default()
                },
                children,
                ..PlanNode::new(PlanOperation::Distinct)
            },
            _ => PlanNode {
                estimated_rows: rows,
                cost,
                self_cost: own,
                children,
                ..PlanNode::other(if operation_text.is_empty() {
                    access_type.unwrap_or_default()
                } else {
                    operation_text
                })
            },
        }
    }

    fn read(&self, raw: &Raw, operation: PlanOperation, children: Vec<PlanNode>) -> PlanNode {
        let alias = text(raw.get("table_name"))
            .or_else(|| text(raw.get("alias")))
            .unwrap_or_else(|| "?".to_owned());
        let name = self.clauses.table_for(Some(&alias)).unwrap_or_else(|| alias.clone());
        let cost = float(raw.get("estimated_total_cost"));
        let rows = int(raw.get("estimated_rows"));
        let covering = flag(raw.get("covering"));
        let lookup = text(raw.get("lookup_condition")).or_else(|| {
            raw.contains_key("ranges")
                .then(|| strings(raw.get("ranges")).join(" OR "))
        });
        let possible_keys = raw
            .contains_key("possible_keys")
            .then(|| strings(raw.get("possible_keys")));

        PlanNode {
            subtitle: Some(Message::text(name.clone())),
            table: Some(name),
            index: text(raw.get("index_name")),
            badge: read_badge(operation, covering, possible_keys.as_deref()),
            rows_examined: rows,
            estimated_rows: rows,
            cost,
            self_cost: self_cost(cost, &children),
            condition: lookup
                .map(|lookup| Condition::new("query_plan.conditions.index_condition", SqlClauses::readable(&lookup))),
            facts: Facts {
                access_type: text(raw.get("index_access_type")).or_else(|| text(raw.get("access_type"))),
                alias: Some(alias),
                covering,
                exact_filter: true,
                ..Facts::default()
            },
            children,
            ..PlanNode::new(operation)
        }
    }

    /// A filter set right on a read is folded into the read: it examines its rows and keeps only a part of them.
    fn filter(&self, raw: &Raw, mut children: Vec<PlanNode>) -> PlanNode {
        let condition = SqlClauses::readable(&text(raw.get("condition")).unwrap_or_else(|| {
            let operation = text(raw.get("operation")).unwrap_or_default();

            operation
                .strip_prefix("Filter:")
                .map_or(operation.clone(), |condition| condition.trim_start().to_owned())
        }));

        if children.len() == 1 && children[0].operation.is_read() && children[0].facts.filter.is_none() {
            let mut read = children.remove(0);

            read.estimated_rows = int(raw.get("estimated_rows")).or(read.estimated_rows);
            read.cost = float(raw.get("estimated_total_cost")).or(read.cost);
            read.self_cost = self_cost(read.cost, &read.children);
            read.facts.filter = Some(condition.clone());
            read.condition = Some(Condition::new("query_plan.conditions.filter", condition));

            return read;
        }

        let cost = float(raw.get("estimated_total_cost"));

        PlanNode {
            label: Message::key("query_plan.operations.filter"),
            subtitle: Some(Message::text(condition.clone())),
            estimated_rows: int(raw.get("estimated_rows")),
            cost,
            self_cost: self_cost(cost, &children),
            condition: Some(Condition::new("query_plan.conditions.filter", condition)),
            children,
            ..PlanNode::new(PlanOperation::Other)
        }
    }

    fn join(&self, raw: &Raw, mut children: Vec<PlanNode>) -> PlanNode {
        let condition = if raw.contains_key("hash_condition") {
            Some(
                strings(raw.get("hash_condition"))
                    .iter()
                    .map(|part| SqlClauses::readable(part))
                    .collect::<Vec<_>>()
                    .join(" AND "),
            )
        } else {
            let operation = text(raw.get("operation")).unwrap_or_default();

            operation.trim_end().strip_suffix(')').and_then(|without| {
                without
                    .find('(')
                    .map(|start| SqlClauses::readable(&without[start + 1..]))
            })
        };
        let cost = float(raw.get("estimated_total_cost"));

        for inner in children.iter_mut().skip(1) {
            if inner.facts.join_condition.is_none() {
                inner.facts.join_condition = condition.clone();
            }
        }

        PlanNode {
            subtitle: condition.clone().map(Message::Text),
            estimated_rows: int(raw.get("estimated_rows")),
            cost,
            self_cost: self_cost(cost, &children),
            condition: condition.map(|condition| Condition::new("query_plan.conditions.join_condition", condition)),
            facts: Facts {
                join_type: text(raw.get("join_type")),
                ..Facts::default()
            },
            children,
            ..PlanNode::new(match text(raw.get("join_algorithm")).as_deref() {
                Some("hash") => PlanOperation::HashJoin,
                Some("merge") => PlanOperation::MergeJoin,
                _ => PlanOperation::NestedLoop,
            })
        }
    }

    fn group(&self, raw: &Raw, children: Vec<PlanNode>) -> PlanNode {
        let key = fields(raw.get("group_items")).or_else(|| self.clauses.group_by());
        let cost = float(raw.get("estimated_total_cost"));
        let rows = int(raw.get("estimated_rows"));
        let temporary = text(raw.get("access_type")).as_deref() == Some("temp_table_aggregate")
            || text(raw.get("operation")).is_some_and(|operation| operation.contains("temporary"));

        PlanNode {
            subtitle: key.as_ref().map(|key| Message::text(format!("GROUP BY {key}"))),
            estimated_rows: rows,
            output_label: match (&rows, &key) {
                (None, Some(key)) => Some(Message::with(
                    "query_plan.output.one_row_per",
                    [("key", crate::query_plan::message::Param::text(key.clone()))],
                )),
                _ => None,
            },
            cost,
            self_cost: self_cost(cost, &children),
            condition: key_condition("query_plan.conditions.group_key", key.as_deref()),
            facts: Facts {
                temporary: Some(temporary),
                key,
                ..Facts::default()
            },
            children,
            ..PlanNode::new(PlanOperation::Group)
        }
    }
}

fn index_operation(index_access_type: &str) -> PlanOperation {
    match index_access_type {
        "index_scan" => PlanOperation::IndexFullScan,
        "index_lookup" | "full_text_search" | "pushed_join_ref" => PlanOperation::IndexLookup,
        "single_row_lookup" | "unique_lookup" | "const" => PlanOperation::UniqueLookup,
        _ => PlanOperation::RangeScan,
    }
}

fn fields(fields: Option<&Value>) -> Option<String> {
    let fields = strings(fields.filter(|fields| fields.is_array()));

    (!fields.is_empty()).then(|| {
        fields
            .iter()
            .map(|field| SqlClauses::readable(field))
            .collect::<Vec<_>>()
            .join(", ")
    })
}
