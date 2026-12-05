//! The plan of SQLite given by EXPLAIN QUERY PLAN: lines id / parent / detail, without cost nor estimated rows. The
//! joined tables are sibling steps in the order of the loops, and the temporary B-trees (sort, group) are siblings too:
//! they are rearranged so that the data flows up from the tables to the result.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::query_plan::clauses::SqlClauses;
use crate::query_plan::message::Message;
use crate::query_plan::parsers::{
    ExplainOutput, int, key_condition, major_minor, one_row_per, read_badge, result_node, text,
};
use crate::query_plan::plan::{Condition, Facts, Plan, PlanNode, PlanOperation};

static READ: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(SCAN|SEARCH)\s+(?:TABLE\s+)?(\S+)(?:\s+AS\s+(\S+))?").expect("the pattern is valid")
});
static TEMPORARY_TREE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^USE TEMP B-TREE FOR (.+)$").expect("the pattern is valid"));
static DERIVED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:MATERIALIZE|CO-ROUTINE)\s+(.+)$").expect("the pattern is valid"));
static SUBQUERY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(CORRELATED )?(?:SCALAR|LIST) SUBQUERY").expect("the pattern is valid"));
static INDEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"USING (?:[A-Z ]*?)INDEX (\S+)").expect("the pattern is valid"));
static PRIMARY_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"USING (?:INTEGER )?PRIMARY KEY").expect("the pattern is valid"));
static CONDITION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((.*)\)\s*$").expect("the pattern is valid"));
static INDEX_COLUMN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\w+)(\s*(?:<=|>=|=|<|>)\s*\?)").expect("the pattern is valid"));

struct Step {
    id: i64,
    detail: String,
}

struct SqliteParser<'a> {
    clauses: &'a SqlClauses,
    steps: HashMap<i64, Vec<Step>>,
}

pub fn parse(output: &ExplainOutput, clauses: &SqlClauses) -> Plan {
    let mut steps: HashMap<i64, Vec<Step>> = HashMap::new();

    for row in output.raw.as_array().into_iter().flatten() {
        steps
            .entry(int(row.get("parent")).unwrap_or(0))
            .or_default()
            .push(Step {
                id: int(row.get("id")).unwrap_or(0),
                detail: text(row.get("detail")).unwrap_or_default(),
            });
    }

    let parser = SqliteParser { clauses, steps };
    let children = parser.level(0, true, true);

    Plan::new(
        "sqlite",
        format!("SQLite {}", major_minor(&output.version)),
        "SQLite",
        false,
        result_node(clauses, None, children),
        output.classic.clone(),
        output.raw.clone(),
    )
}

impl SqliteParser<'_> {
    /// The sibling steps under a parent, assembled in a single tree: joined reads, then group, deduplication and sort,
    /// the subqueries attached to the step above.
    fn level(&self, parent: i64, top_level: bool, joinable: bool) -> Vec<PlanNode> {
        let mut sources: Vec<PlanNode> = Vec::new();
        let mut derived: Vec<(String, PlanNode)> = Vec::new();
        let mut subqueries: Vec<PlanNode> = Vec::new();
        let mut temporary_trees: Vec<String> = Vec::new();

        for step in self.steps.get(&parent).into_iter().flatten() {
            let detail = step.detail.as_str();

            if detail.starts_with("SCAN ") || detail.starts_with("SEARCH ") {
                sources.push(self.read(detail, self.level(step.id, false, true), top_level));
            } else if let Some(found) = TEMPORARY_TREE.captures(detail) {
                temporary_trees.push(found[1].to_owned());
            } else if let Some(found) = DERIVED.captures(detail) {
                let name = found[1].trim().to_owned();

                derived.push((
                    name.to_lowercase(),
                    PlanNode {
                        subtitle: Some(Message::text(name)),
                        children: self.level(step.id, false, true),
                        ..PlanNode::new(if detail.starts_with("MATERIALIZE") {
                            PlanOperation::Materialize
                        } else {
                            PlanOperation::Subquery
                        })
                    },
                ));
            } else if let Some(found) = SUBQUERY.captures(detail) {
                subqueries.push(PlanNode {
                    subtitle: Some(Message::text(detail)),
                    facts: Facts {
                        dependent: found.get(1).is_some(),
                        ..Facts::default()
                    },
                    children: self.level(step.id, false, true),
                    ..PlanNode::new(PlanOperation::Subquery)
                });
            } else if detail == "COMPOUND QUERY" {
                sources.push(PlanNode {
                    children: self.level(step.id, false, false),
                    ..PlanNode::new(PlanOperation::Union)
                });
            } else {
                sources.push(PlanNode {
                    children: self.level(step.id, false, !detail.starts_with("MULTI-INDEX OR")),
                    ..PlanNode::other(detail)
                });
            }
        }

        for source in &mut sources {
            let name = source.facts.alias.as_deref().unwrap_or_default().to_lowercase();

            if let Some(position) = derived
                .iter()
                .position(|(derived_name, _)| !name.is_empty() && *derived_name == name)
            {
                source.children.push(derived.remove(position).1);
            }
        }

        let nodes: Vec<PlanNode> = derived.into_iter().map(|(_, node)| node).chain(sources).collect();

        if nodes.is_empty() {
            return subqueries;
        }

        let top = if joinable { join(nodes) } else { Err(nodes) };

        match top {
            Ok(node) => {
                let mut node = self.with_temporary_trees(node, &temporary_trees, top_level);

                node.children.extend(subqueries);

                vec![node]
            }
            Err(nodes) if nodes.len() == 1 => {
                let mut node = self.with_temporary_trees(
                    nodes.into_iter().next().expect("there is one node"),
                    &temporary_trees,
                    top_level,
                );

                node.children.extend(subqueries);

                vec![node]
            }
            Err(nodes) => nodes.into_iter().chain(subqueries).collect(),
        }
    }

    /// The temporary B-trees, applied in the order they run: group, deduplication, then sort.
    fn with_temporary_trees(&self, mut node: PlanNode, purposes: &[String], top_level: bool) -> PlanNode {
        let has = |purpose: &str| purposes.iter().any(|candidate| candidate.contains(purpose));

        if has("GROUP BY") {
            let key = if top_level { self.clauses.group_by() } else { None };

            node = PlanNode {
                subtitle: key.as_ref().map(|key| Message::text(format!("GROUP BY {key}"))),
                output_label: Some(one_row_per(key.as_deref())),
                condition: key_condition("query_plan.conditions.group_key", key.as_deref()),
                facts: Facts {
                    temporary: Some(true),
                    key,
                    ..Facts::default()
                },
                children: vec![node],
                ..PlanNode::new(PlanOperation::Group)
            };
        }

        if has("DISTINCT") {
            node = PlanNode {
                subtitle: Some(Message::text("SELECT DISTINCT")),
                output_label: Some(Message::key("query_plan.output.distinct_rows")),
                facts: Facts {
                    temporary: Some(true),
                    ..Facts::default()
                },
                children: vec![node],
                ..PlanNode::new(PlanOperation::Distinct)
            };
        }

        if has("ORDER BY") {
            let key = if top_level { self.clauses.order_by() } else { None };

            node = PlanNode {
                subtitle: key.clone().map(Message::Text),
                condition: key_condition("query_plan.conditions.sort_key", key.as_deref()),
                facts: Facts {
                    filesort: Some(true),
                    key,
                    ..Facts::default()
                },
                children: vec![node],
                ..PlanNode::new(PlanOperation::Sort)
            };
        }

        node
    }

    /// A SCAN or SEARCH line. SQLite does not say which filter it applies: the one of the WHERE is offered, and the
    /// alert keeps it only when it bears on a column of this table.
    fn read(&self, detail: &str, children: Vec<PlanNode>, top_level: bool) -> PlanNode {
        let found = READ.captures(detail).expect("a SCAN or SEARCH line names its table");
        let named = found[2].to_owned();
        let alias = found
            .get(3)
            .map_or_else(|| named.clone(), |alias| alias.as_str().to_owned());
        let name = self
            .clauses
            .table_for(Some(&alias))
            .or_else(|| self.clauses.table_for(Some(&named)))
            .unwrap_or_else(|| named.clone());
        let index = INDEX.captures(detail).map(|found| found[1].to_owned());
        let primary_key = PRIMARY_KEY.is_match(detail);
        let condition = CONDITION.captures(detail).map(|found| found[1].to_owned());
        let covering = detail.contains("COVERING INDEX");
        let equality = condition
            .as_deref()
            .is_some_and(|condition| !condition.contains(['<', '>']));

        let operation = match () {
            () if &found[1] == "SCAN" && index.is_none() && !primary_key => PlanOperation::FullScan,
            () if &found[1] == "SCAN" => PlanOperation::IndexFullScan,
            () if primary_key && equality => PlanOperation::UniqueLookup,
            () if equality => PlanOperation::IndexLookup,
            () => PlanOperation::RangeScan,
        };

        let filter = if operation == PlanOperation::FullScan && top_level {
            self.clauses.where_clause()
        } else {
            None
        };
        let index_condition = condition.map(|condition| {
            INDEX_COLUMN
                .replace_all(&condition, format!("{alias}.$1$2").as_str())
                .into_owned()
        });

        PlanNode {
            subtitle: Some(Message::text(name.clone())),
            table: Some(name),
            index: index.or_else(|| primary_key.then(|| "PRIMARY KEY".to_owned())),
            badge: read_badge(operation, covering, None),
            condition: match (&filter, &index_condition) {
                (Some(filter), _) => Some(Condition::new("query_plan.conditions.filter", filter.clone())),
                (None, Some(condition)) => Some(Condition::new(
                    "query_plan.conditions.index_condition",
                    condition.clone(),
                )),
                (None, None) => None,
            },
            facts: Facts {
                access_type: Some(detail.to_owned()),
                alias: Some(alias),
                filter,
                exact_filter: false,
                covering,
                index_condition,
                ..Facts::default()
            },
            children,
            ..PlanNode::new(operation)
        }
    }
}

/// The sibling reads joined two by two in the order of the loops; other steps stay side by side, given back as they
/// came.
fn join(mut nodes: Vec<PlanNode>) -> Result<PlanNode, Vec<PlanNode>> {
    if nodes.len() == 1 {
        return Ok(nodes.remove(0));
    }

    if !nodes
        .iter()
        .all(|node| node.operation.is_read() || node.operation == PlanOperation::Other)
    {
        return Err(nodes);
    }

    let mut nodes = nodes.into_iter();
    let mut current = nodes.next().expect("there are nodes");

    for mut inner in nodes {
        let condition = inner.facts.index_condition.clone();

        inner.facts.join_condition = condition.clone();
        current = PlanNode {
            subtitle: condition.clone().map(Message::Text),
            condition: condition.map(|condition| Condition::new("query_plan.conditions.join_condition", condition)),
            children: vec![current, inner],
            ..PlanNode::new(PlanOperation::NestedLoop)
        };
    }

    Ok(current)
}
