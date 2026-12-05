//! The plan of MySQL given by EXPLAIN FORMAT=JSON in its first version (query_block, nested_loop, table…), and the one
//! of MariaDB, close to it: there the sort and the temporary table wrap what they hold (filesort, temporary_table), the
//! tables joined through a buffer are in block-nl-join, and the costs only exist from MariaDB 11.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::query_plan::clauses::SqlClauses;
use crate::query_plan::message::Message;
use crate::query_plan::parsers::{
    ExplainOutput, flag, float, int, key_condition, major_minor, one_row_per, read_badge, result_node, strings, text,
};
use crate::query_plan::plan::{Condition, Facts, Plan, PlanNode, PlanOperation, round};

/// The keys holding subqueries attached to the step that contains them.
const SUBQUERY_KEYS: [&str; 5] = [
    "attached_subqueries",
    "select_list_subqueries",
    "having_subqueries",
    "optimized_away_subqueries",
    "subqueries",
];

static MARIADB_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(\d+\.\d+)\.\d+-MariaDB").expect("the pattern is valid"));

type Part = Map<String, Value>;

pub struct MySqlParser<'a> {
    clauses: &'a SqlClauses,
    mariadb: bool,
}

fn object(value: Option<&Value>) -> Part {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

impl<'a> MySqlParser<'a> {
    pub fn new(clauses: &'a SqlClauses, mariadb: bool) -> Self {
        Self { clauses, mariadb }
    }

    pub fn parse(&self, output: &ExplainOutput) -> Plan {
        let block = object(output.raw.get("query_block"));
        let total = if self.mariadb {
            float(block.get("cost"))
        } else {
            float(block.get("cost_info").and_then(|info| info.get("query_cost")))
        };
        let (driver, engine) = if self.mariadb {
            ("mariadb", "MariaDB")
        } else {
            ("mysql", "MySQL")
        };
        let version = match MARIADB_VERSION.captures(&output.version) {
            Some(found) if self.mariadb => found[1].to_owned(),
            _ => major_minor(&output.version),
        };

        Plan::new(
            driver,
            format!("{engine} {version}"),
            engine,
            total.is_some(),
            result_node(self.clauses, total, self.content(&block, true)),
            output.classic.clone(),
            output.raw.clone(),
        )
    }

    /// The steps of a part of the plan: the first key it knows gives the step, the subqueries are attached to it.
    fn content(&self, part: &Part, top_level: bool) -> Vec<PlanNode> {
        let mut nodes = Vec::new();

        for (key, value) in part {
            if !(value.is_object() || value.is_array()) || SUBQUERY_KEYS.contains(&key.as_str()) {
                continue;
            }

            if let Some(found) = self.part(key, value, top_level) {
                nodes = found;
                break;
            }
        }

        let subqueries = self.subqueries(part);

        if nodes.is_empty() {
            return subqueries;
        }

        nodes[0].children.extend(subqueries);

        nodes
    }

    /// The steps of a key of the plan, or none when it describes no step.
    fn part(&self, key: &str, value: &Value, top_level: bool) -> Option<Vec<PlanNode>> {
        let part = object(Some(value));

        if self.mariadb {
            match key {
                "filesort" => return Some(vec![self.filesort(&part, top_level)]),
                "temporary_table" => return Some(vec![self.temporary_table(&part, top_level)]),
                "read_sorted_file" | "expression_cache" => return Some(self.content(&part, top_level)),
                "block-nl-join" => return Some(self.join(&[json!({ "block-nl-join": value })])),
                _ => {}
            }
        }

        Some(match key {
            "ordering_operation" => self.ordering(&part, top_level),
            "grouping_operation" => vec![self.group_node(
                if top_level { self.clauses.group_by() } else { None },
                self.content(&part, false),
                Facts {
                    temporary: Some(flag(part.get("using_temporary_table"))),
                    filesort: Some(flag(part.get("using_filesort"))),
                    ..Facts::default()
                },
            )],
            "duplicates_removal" => vec![PlanNode {
                subtitle: (top_level && self.clauses.is_distinct()).then(|| Message::text("SELECT DISTINCT")),
                output_label: Some(Message::key("query_plan.output.distinct_rows")),
                facts: Facts {
                    temporary: Some(flag(part.get("using_temporary_table"))),
                    ..Facts::default()
                },
                children: self.content(&part, false),
                ..PlanNode::new(PlanOperation::Distinct)
            }],
            "windowing" => vec![PlanNode {
                children: self.content(&part, false),
                ..PlanNode::other("windowing")
            }],
            "buffer_result" => self.content(&part, top_level),
            "union_result" => vec![self.union(&part)],
            "nested_loop" => self.join(value.as_array().map_or(&[][..], Vec::as_slice)),
            "table" => vec![self.read(part, None, 0.0, false, false)],
            _ => return None,
        })
    }

    /// A sort only shows when it is made apart (filesort): otherwise the order already comes from an index.
    fn ordering(&self, value: &Part, top_level: bool) -> Vec<PlanNode> {
        let children = self.content(value, top_level);
        let filesort = flag(value.get("using_filesort"));
        let temporary = flag(value.get("using_temporary_table"));

        if !filesort && !temporary {
            return children;
        }

        vec![self.sort_node(
            if top_level { self.clauses.order_by() } else { None },
            children,
            Facts {
                filesort: Some(filesort),
                temporary: Some(temporary),
                ..Facts::default()
            },
            float(value.get("cost_info").and_then(|info| info.get("sort_cost"))),
        )]
    }

    fn sort_node(&self, key: Option<String>, children: Vec<PlanNode>, facts: Facts, own_cost: Option<f64>) -> PlanNode {
        let rows = match children.as_slice() {
            [child] => child.estimated_rows,
            _ => None,
        };
        let children_cost: f64 = children.iter().map(|child| child.cost.unwrap_or(0.0)).sum();

        PlanNode {
            subtitle: key.clone().map(Message::Text),
            estimated_rows: rows,
            cost: own_cost.map(|cost| cost + children_cost),
            self_cost: own_cost,
            condition: key_condition("query_plan.conditions.sort_key", key.as_deref()),
            facts: Facts { key, ..facts },
            children,
            ..PlanNode::new(PlanOperation::Sort)
        }
    }

    /// MySQL does not estimate the number of groups: the edge says « 1 row per … ».
    fn group_node(&self, key: Option<String>, children: Vec<PlanNode>, facts: Facts) -> PlanNode {
        PlanNode {
            subtitle: key.as_ref().map(|key| Message::text(format!("GROUP BY {key}"))),
            output_label: Some(one_row_per(key.as_deref())),
            condition: key_condition("query_plan.conditions.group_key", key.as_deref()),
            facts: Facts { key, ..facts },
            children,
            ..PlanNode::new(PlanOperation::Group)
        }
    }

    fn union(&self, value: &Part) -> PlanNode {
        let children = value
            .get("query_specifications")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .flat_map(|specification| {
                let block = specification
                    .get("query_block")
                    .and_then(Value::as_object)
                    .unwrap_or(specification);

                self.content(block, false)
            })
            .collect();

        PlanNode {
            subtitle: text(value.get("table_name")).map(Message::Text),
            facts: Facts {
                temporary: Some(flag(value.get("using_temporary_table"))),
                ..Facts::default()
            },
            children,
            ..PlanNode::new(PlanOperation::Union)
        }
    }

    /// The tables of a nested loop, joined two by two in the order they run (outer table first).
    fn join(&self, items: &[Value]) -> Vec<PlanNode> {
        let mut current: Option<PlanNode> = None;
        let mut outer_rows: Option<i64> = None;
        let mut previous_cost = 0.0;

        for item in items.iter().filter_map(Value::as_object) {
            let (table, join_buffer) = self.joined_table(item);

            let Some(table) = table else {
                let inner = self.content(item, false).into_iter().next();

                current = match current {
                    None => inner,
                    Some(outer) => Some(join_node(outer, inner, false, None)),
                };

                continue;
            };

            let read = self.read(table.clone(), outer_rows, previous_cost, current.is_some(), join_buffer);

            outer_rows = int(table.get("rows_produced_per_join")).or(read.estimated_rows);
            previous_cost = read.cost.unwrap_or(previous_cost);

            current = Some(match current {
                None => read,
                Some(outer) => {
                    let condition = read.facts.join_condition.clone();

                    join_node(outer, Some(read), self.is_hash_join(item), condition)
                }
            });
        }

        current.into_iter().collect()
    }

    /// The table of an item of a nested loop, and whether it is read through a join buffer.
    fn joined_table(&self, item: &Part) -> (Option<Part>, bool) {
        if self.mariadb
            && let Some(block) = item.get("block-nl-join").and_then(Value::as_object)
        {
            let mut table = object(block.get("table"));

            if let Some(condition) = block.get("attached_condition") {
                table.insert("attached_condition".to_owned(), condition.clone());
            }

            return ((!table.is_empty()).then_some(table), true);
        }

        match item.get("table").and_then(Value::as_object) {
            Some(table) => (Some(table.clone()), table.contains_key("using_join_buffer")),
            None => (None, false),
        }
    }

    fn is_hash_join(&self, item: &Part) -> bool {
        if self.mariadb {
            let block = item.get("block-nl-join");

            return text(block.and_then(|block| block.get("join_type"))).is_some_and(|kind| kind.contains("BNLH"))
                || text(
                    block
                        .and_then(|block| block.get("table"))
                        .and_then(|table| table.get("access_type")),
                )
                .is_some_and(|access| access.contains("hash"));
        }

        text(item.get("table").and_then(|table| table.get("using_join_buffer")))
            .is_some_and(|buffer| buffer.to_lowercase().contains("hash"))
    }

    /// The read of a table. The rows examined by an inner table are multiplied by the rows of the outer one, and its
    /// own cost is the gap between its cumulated cost (prefix_cost) and the one of the previous table. MariaDB gives
    /// the own cost of each table (cost), not a cumulated one.
    fn read(
        &self,
        mut table: Part,
        outer_rows: Option<i64>,
        previous_cost: f64,
        inner: bool,
        join_buffer: bool,
    ) -> PlanNode {
        if self.mariadb {
            if let Some(own_cost) = float(table.get("cost")) {
                table.insert(
                    "cost_info".to_owned(),
                    json!({ "prefix_cost": previous_cost + own_cost }),
                );
            }

            if let Some(access) = text(table.get("access_type"))
                && let Some(stripped) = access.strip_prefix("hash_")
            {
                table.insert("access_type".to_owned(), Value::String(stripped.to_owned()));
            }
        }

        let access_type = text(table.get("access_type"));
        let operation = read_operation(access_type.as_deref());
        let alias = text(table.get("table_name")).unwrap_or_else(|| "?".to_owned());
        let name = self.clauses.table_for(Some(&alias)).unwrap_or_else(|| alias.clone());
        let per_scan = int(table.get("rows_examined_per_scan").or_else(|| table.get("rows")));
        let filtered = float(table.get("filtered"));
        let cost = float(table.get("cost_info").and_then(|info| info.get("prefix_cost")));
        let possible_keys = match () {
            () if table.contains_key("possible_keys") => Some(strings(table.get("possible_keys"))),
            () if operation.is_read() => Some(Vec::new()),
            () => None,
        };
        let covering = flag(table.get("using_index"));
        let multiplier = outer_rows.unwrap_or(1).max(1);
        let (join_condition, filter) = self.join_and_filter(&table, &alias, inner, join_buffer);
        let estimated_rows = int(table.get("rows_produced_per_join")).or_else(|| match (per_scan, filtered) {
            (Some(per_scan), Some(filtered)) => {
                Some((per_scan as f64 * filtered / 100.0 * multiplier as f64).round() as i64)
            }
            _ => per_scan,
        });
        let mut children = self.derived_table(&table);

        children.extend(self.subqueries(&table));

        PlanNode {
            label: if operation == PlanOperation::Other {
                Message::text(access_type.clone().unwrap_or_else(|| "table".to_owned()))
            } else {
                operation.label()
            },
            subtitle: Some(Message::text(name.clone())),
            table: Some(name),
            index: text(table.get("key")),
            badge: read_badge(operation, covering, possible_keys.as_deref()),
            rows_examined: per_scan.map(|per_scan| per_scan * multiplier),
            estimated_rows,
            cost,
            self_cost: cost.map(|cost| round((cost - previous_cost).max(0.0), 2)),
            condition: match (&filter, text(table.get("index_condition"))) {
                (Some(filter), _) => Some(Condition::new("query_plan.conditions.filter", filter.clone())),
                (None, Some(condition)) => Some(Condition::new(
                    "query_plan.conditions.index_condition",
                    SqlClauses::readable(&condition),
                )),
                (None, None) => None,
            },
            facts: Facts {
                access_type,
                alias: Some(alias),
                possible_keys,
                filter,
                exact_filter: true,
                filtered,
                join_condition,
                join_buffer,
                covering,
                key: table
                    .contains_key("used_key_parts")
                    .then(|| strings(table.get("used_key_parts")).join(", ")),
                ..Facts::default()
            },
            children,
            ..PlanNode::new(operation)
        }
    }

    /// The join condition of an inner table and the filter left. With an index, the join is read in `ref`; with a join
    /// buffer, the condition attached to the table is the join itself.
    fn join_and_filter(
        &self,
        table: &Part,
        alias: &str,
        inner: bool,
        join_buffer: bool,
    ) -> (Option<String>, Option<String>) {
        let attached = text(table.get("attached_condition")).map(|condition| SqlClauses::readable(&condition));

        if !inner {
            return (None, self.without_single_table_prefix(attached, alias));
        }

        let references: Vec<String> = strings(table.get("ref"))
            .into_iter()
            .filter(|reference| reference != "const" && !reference.starts_with("func"))
            .collect();

        if !references.is_empty() && !join_buffer {
            let parts = strings(table.get("used_key_parts"));
            let condition = references
                .iter()
                .enumerate()
                .map(|(position, reference)| {
                    let segments: Vec<&str> = reference.split('.').collect();
                    let column = segments[segments.len().saturating_sub(2)..].join(".");

                    format!("{alias}.{} = {column}", parts.get(position).map_or("?", String::as_str))
                })
                .collect::<Vec<_>>()
                .join(" AND ");

            return (Some(condition), attached);
        }

        (attached, None)
    }

    /// The filter of a query on a single table, without the prefix of the table MySQL adds to each column.
    fn without_single_table_prefix(&self, condition: Option<String>, alias: &str) -> Option<String> {
        let condition = condition?;

        if self.clauses.table_names().len() > 1 {
            return Some(condition);
        }

        let prefix = format!("{alias}.");
        let bytes = condition.as_bytes();
        let mut cleaned = String::with_capacity(condition.len());
        let mut index = 0;

        while index < condition.len() {
            let starts_prefix = condition[index..].starts_with(&prefix)
                && index.checked_sub(1).is_none_or(|before| {
                    !(bytes[before].is_ascii_alphanumeric() || bytes[before] == b'_' || bytes[before] == b'.')
                })
                && bytes
                    .get(index + prefix.len())
                    .is_some_and(|after| after.is_ascii_alphanumeric() || *after == b'_');

            if starts_prefix {
                index += prefix.len();
                continue;
            }

            let character = condition[index..].chars().next().expect("the index is on a character");

            cleaned.push(character);
            index += character.len_utf8();
        }

        Some(cleaned)
    }

    /// The subquery filling a derived table (FROM (SELECT …) alias).
    fn derived_table(&self, table: &Part) -> Vec<PlanNode> {
        let Some(derived) = table.get("materialized_from_subquery").and_then(Value::as_object) else {
            return Vec::new();
        };
        let block = derived.get("query_block").and_then(Value::as_object).unwrap_or(derived);

        vec![PlanNode {
            subtitle: Some(Message::text(text(table.get("table_name")).unwrap_or_default())),
            facts: Facts {
                dependent: flag(derived.get("dependent")),
                temporary: Some(flag(derived.get("using_temporary_table"))),
                ..Facts::default()
            },
            children: self.content(block, false),
            ..PlanNode::new(PlanOperation::Subquery)
        }]
    }

    /// The subqueries attached to a part of the plan (WHERE, list of the SELECT, HAVING).
    fn subqueries(&self, part: &Part) -> Vec<PlanNode> {
        let mut nodes = Vec::new();

        for key in SUBQUERY_KEYS {
            let items: Vec<&Part> = match part.get(key) {
                Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
                Some(Value::Object(items)) => items.values().filter_map(Value::as_object).collect(),
                _ => Vec::new(),
            };

            for subquery in items {
                let block = subquery
                    .get("query_block")
                    .and_then(Value::as_object)
                    .or_else(|| {
                        subquery
                            .get("subquery")
                            .and_then(|inner| inner.get("query_block"))
                            .and_then(Value::as_object)
                    })
                    .unwrap_or(subquery);

                nodes.push(PlanNode {
                    subtitle: text(block.get("select_id")).map(|id| Message::text(format!("select #{id}"))),
                    facts: Facts {
                        dependent: flag(subquery.get("dependent")),
                        ..Facts::default()
                    },
                    children: self.content(block, false),
                    ..PlanNode::new(PlanOperation::Subquery)
                });
            }
        }

        nodes
    }

    /// The filesort of a query grouped without ORDER BY serves the group: it becomes the group step.
    fn filesort(&self, value: &Part, top_level: bool) -> PlanNode {
        let temporary = value.contains_key("temporary_table");
        let children = if temporary {
            self.content(&object(value.get("temporary_table")), false)
        } else {
            self.content(value, false)
        };
        let sort_key = text(value.get("sort_key"));

        if top_level && self.clauses.group_by().is_some() && self.clauses.order_by().is_none() {
            return self.group_node(
                self.clauses.group_by(),
                children,
                Facts {
                    temporary: Some(temporary),
                    filesort: Some(true),
                    ..Facts::default()
                },
            );
        }

        self.sort_node(
            if top_level {
                self.clauses.order_by().or(sort_key)
            } else {
                sort_key
            },
            children,
            Facts {
                filesort: Some(true),
                temporary: Some(temporary),
                ..Facts::default()
            },
            None,
        )
    }

    /// A temporary table serves the GROUP BY or the DISTINCT of the query; elsewhere, it stores an intermediate result.
    fn temporary_table(&self, value: &Part, top_level: bool) -> PlanNode {
        let children = self.content(value, false);
        let temporary = Facts {
            temporary: Some(true),
            ..Facts::default()
        };

        match () {
            () if top_level && self.clauses.group_by().is_some() => {
                self.group_node(self.clauses.group_by(), children, temporary)
            }
            () if top_level && self.clauses.is_distinct() => PlanNode {
                subtitle: Some(Message::text("SELECT DISTINCT")),
                output_label: Some(Message::key("query_plan.output.distinct_rows")),
                facts: temporary,
                children,
                ..PlanNode::new(PlanOperation::Distinct)
            },
            () => PlanNode {
                subtitle: Some(Message::key("query_plan.subtitles.temporary_table")),
                facts: temporary,
                children,
                ..PlanNode::new(PlanOperation::Materialize)
            },
        }
    }
}

fn read_operation(access_type: Option<&str>) -> PlanOperation {
    match access_type {
        Some("ALL") => PlanOperation::FullScan,
        Some("index") => PlanOperation::IndexFullScan,
        Some("range" | "index_merge") => PlanOperation::RangeScan,
        Some("ref" | "ref_or_null" | "fulltext" | "index_subquery") => PlanOperation::IndexLookup,
        Some("eq_ref" | "const" | "system" | "unique_subquery") => PlanOperation::UniqueLookup,
        _ => PlanOperation::Other,
    }
}

fn join_node(outer: PlanNode, inner: Option<PlanNode>, hash: bool, condition: Option<String>) -> PlanNode {
    let children: Vec<PlanNode> = std::iter::once(outer).chain(inner).collect();
    let last = children.last().expect("a join has its outer step");

    PlanNode {
        subtitle: condition.clone().map(Message::Text),
        estimated_rows: last.estimated_rows,
        cost: last.cost,
        self_cost: last.cost.map(|_| 0.0),
        condition: condition.map(|condition| Condition::new("query_plan.conditions.join_condition", condition)),
        children,
        ..PlanNode::new(if hash {
            PlanOperation::HashJoin
        } else {
            PlanOperation::NestedLoop
        })
    }
}
