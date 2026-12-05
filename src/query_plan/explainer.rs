//! The sentences explaining each step and the lines of its detail panel, written from fixed messages so that they stay
//! stable and exact. In a comparison, they also give the figures of before.

use serde_json::{Map, Value};

use crate::query_plan::message::{Message, NumberFormat, Param};
use crate::query_plan::plan::{Detail, Plan, PlanNode, PlanOperation, Severity};

pub fn explain(plan: &mut Plan, bindings: &Map<String, Value>) {
    for index in 0..plan.nodes.len() {
        let explanation = explanation(plan, index);
        let details = details(plan, index, bindings);
        let node = &mut plan.nodes[index];

        node.explanation = explanation;
        node.details = details;
    }
}

fn explanation(plan: &Plan, index: usize) -> Vec<Message> {
    let node = &plan.nodes[index];
    let engine = plan.engine;
    let key = node.facts.key.clone();
    let input_rows = plan.input_rows(index).or(node.estimated_rows);
    let parent = plan.parent(index);
    let index_name = node.index.clone().unwrap_or_default();
    let message = |name: &str, params: Vec<(&str, Param)>| {
        let mut message = Message::with(
            &format!("query_plan.explanations.{name}"),
            [("engine", Param::text(engine))],
        );

        if let Message::Translatable { params: all, .. } = &mut message {
            for (param, value) in params {
                all.insert(param.to_owned(), value);
            }
        }

        message
    };
    let key_param = |fallback: &str| match &key {
        Some(key) => Param::text(key.clone()),
        None => Param::message(Message::key(&format!("query_plan.explanations.{fallback}"))),
    };
    let totals = plan.totals();

    let sentence = match node.operation {
        PlanOperation::Result if totals.alerts.danger + totals.alerts.warn > 0 => message("result_with_alerts", vec![]),
        PlanOperation::Result => message("result", vec![]),
        PlanOperation::FullScan => match () {
            () if node.has_alert_code("JOIN_WITHOUT_INDEX") => message(
                "full_scan_join",
                vec![("table", Param::text(node.table.clone().unwrap_or_default()))],
            ),
            () if node.has_alert_code("FULL_SCAN") => match node.rows_examined {
                None => message("full_scan_filter_all", vec![]),
                Some(rows) => message("full_scan_filter", vec![("rows", Param::rows(rows))]),
            },
            () if parent.is_some_and(|parent| parent.operation == PlanOperation::Hash) => {
                message("full_scan_hash", vec![])
            }
            () => message("full_scan", vec![]),
        },
        PlanOperation::IndexFullScan => message("index_full_scan", vec![("index", Param::text(index_name))]),
        PlanOperation::RangeScan => message("range_scan", vec![("index", Param::text(index_name))]),
        PlanOperation::IndexLookup => message("index_lookup", vec![("index", Param::text(index_name))]),
        PlanOperation::UniqueLookup => message("unique_lookup", vec![("index", Param::text(index_name))]),
        PlanOperation::NestedLoop => message("nested_loop", vec![]),
        PlanOperation::HashJoin => message("hash_join", vec![]),
        PlanOperation::MergeJoin => message("merge_join", vec![]),
        PlanOperation::Hash => match &node.table {
            None => message("hash", vec![]),
            Some(table) => message("hash_table", vec![("table", Param::text(table.clone()))]),
        },
        PlanOperation::Group => match () {
            () if node.facts.temporary == Some(true) => {
                message("group_temporary", vec![("key", key_param("group_key"))])
            }
            () if node.facts.strategy.as_deref() == Some("Hashed") => {
                message("group_hashed", vec![("key", key_param("key"))])
            }
            () => match &key {
                None => message("group_all", vec![]),
                Some(key) => message("group_ordered", vec![("key", Param::text(key.clone()))]),
            },
        },
        PlanOperation::Sort => match input_rows {
            None => message("sort", vec![("key", key_param("sort_key"))]),
            Some(rows) => message(
                "sort_rows",
                vec![("rows", Param::rows(rows)), ("key", key_param("sort_key"))],
            ),
        },
        PlanOperation::Distinct if node.facts.temporary == Some(true) => message("distinct_temporary", vec![]),
        PlanOperation::Distinct => message("distinct", vec![]),
        PlanOperation::Limit => message(
            "limit",
            vec![(
                "limit",
                Param::text(
                    node.facts
                        .limit
                        .or(node.estimated_rows)
                        .map_or_else(String::new, |limit| limit.to_string()),
                ),
            )],
        ),
        PlanOperation::Subquery if node.facts.dependent => message("dependent_subquery", vec![]),
        PlanOperation::Subquery => message("subquery", vec![]),
        PlanOperation::Materialize => message("materialize", vec![]),
        PlanOperation::Union => message("union", vec![]),
        PlanOperation::Other => message("other", vec![("label", Param::message(node.label.clone()))]),
    };

    let covering = matches!(
        node.operation,
        PlanOperation::IndexFullScan | PlanOperation::RangeScan | PlanOperation::IndexLookup
    ) && node.facts.covering;

    let mut sentences = vec![sentence];

    if covering {
        sentences.push(message("covering", vec![]));
    }

    sentences.extend(comparison_sentence(plan, index));

    sentences
}

/// In a comparison, what changed for this step: an alert that remains with fewer rows, or fewer rows read.
fn comparison_sentence(plan: &Plan, index: usize) -> Option<Message> {
    let node = &plan.nodes[index];
    let before = node.before.as_ref()?;
    let remaining = node
        .alerts
        .iter()
        .any(|alert| alert.status.as_deref() == Some("remaining"));

    if remaining
        && let (Some(rows), Some(rows_before)) = (plan.input_rows(index), before.input_rows)
        && rows != rows_before
    {
        return Some(Message::with(
            "query_plan.explanations.remaining_alert",
            [("rows", Param::rows(rows)), ("before", Param::rows(rows_before))],
        ));
    }

    if node.operation.is_read()
        && let (Some(rows), Some(rows_before)) = (node.rows_examined, before.rows_examined)
        && rows != rows_before
    {
        return Some(Message::with(
            "query_plan.explanations.rows_before",
            [
                ("rows", Param::rows(rows_before)),
                ("step", Param::message(before.label.clone())),
            ],
        ));
    }

    None
}

fn label(key: &str) -> Message {
    Message::key(&format!("query_plan.details.{key}"))
}

fn detail(key: &str, value: Message) -> Detail {
    Detail {
        label: label(key),
        value,
        mono: false,
        tone: None,
    }
}

fn details(plan: &Plan, index: usize, bindings: &Map<String, Value>) -> Vec<Detail> {
    let node = &plan.nodes[index];
    let before = node.before.as_ref();
    let none = || Message::key("query_plan.details.none");

    if node.operation == PlanOperation::Result {
        let totals = plan.totals();
        let improved = matches!(
            (before.and_then(|before| before.cost), node.cost),
            (Some(before), Some(cost)) if cost < before
        );
        let mut details = Vec::new();

        if let Some(cost) = node.cost {
            details.push(Detail {
                tone: improved.then(|| "good".to_owned()),
                ..detail("total_cost", number(cost, NumberFormat::Decimal))
            });
        }

        if let Some(cost) = before.and_then(|before| before.cost) {
            details.push(detail("before", number(cost, NumberFormat::Decimal)));
        }

        details.push(detail("steps", Message::text(plan.nodes.len().to_string())));
        details.push(detail(
            "alerts",
            Message::text((totals.alerts.danger + totals.alerts.warn).to_string()),
        ));

        for (name, value) in bindings {
            details.push(Detail {
                mono: true,
                ..detail("parameter", Message::text(format!(":{name} = {}", exported(value))))
            });
        }

        return details;
    }

    if node.operation.is_read() {
        let mut details = Vec::new();
        let alert = node.has_alert(Severity::Danger);

        if let Some(access) = &node.facts.access_type {
            details.push(Detail {
                mono: true,
                tone: alert.then(|| "danger".to_owned()),
                ..detail("access", Message::text(access.clone()))
            });
        }

        if let Some(keys) = &node.facts.possible_keys {
            details.push(Detail {
                mono: !keys.is_empty(),
                ..detail(
                    "possible_keys",
                    if keys.is_empty() {
                        none()
                    } else {
                        Message::text(keys.join(", "))
                    },
                )
            });
        }

        details.push(Detail {
            mono: node.index.is_some(),
            ..detail("used_index", node.index.clone().map_or_else(none, Message::Text))
        });

        if let Some(rows) = node.rows_examined {
            details.push(detail(
                "rows_examined",
                rows_with_before(rows, before.and_then(|before| before.rows_examined)),
            ));
        }

        if let Some(rows) = node.estimated_rows
            && Some(rows) != node.rows_examined
        {
            details.push(detail(
                "rows_kept",
                match node.facts.filtered {
                    Some(share) => Message::with(
                        "query_plan.details.rows_filtered",
                        [("rows", Param::rows(rows)), ("share", Param::decimal(share))],
                    ),
                    None => number(rows as f64, NumberFormat::Rows),
                },
            ));
        }

        details.extend(cost_details(node));

        return details;
    }

    let input_rows = plan.input_rows(index);
    let yes_no = |value: bool| Message::key(if value { "common.yes" } else { "common.no" });
    let mut details = Vec::new();

    if let Some(temporary) = node.facts.temporary {
        details.push(detail("temporary_table", yes_no(temporary)));
    }

    if let Some(filesort) = node.facts.filesort
        && matches!(plan.driver, "mysql" | "mariadb")
    {
        details.push(detail("filesort", yes_no(filesort)));
    }

    if let Some(join_type) = &node.facts.join_type {
        details.push(detail("type", Message::text(join_type.clone())));
    }

    if let Some(rows) = input_rows {
        details.push(detail(
            "input_rows",
            rows_with_before(rows, before.and_then(|before| before.input_rows)),
        ));
    }

    if let Some(rows) = node.estimated_rows {
        details.push(detail("output_rows", number(rows as f64, NumberFormat::Rows)));
    }

    details.extend(cost_details(node));

    details
}

fn cost_details(node: &PlanNode) -> Vec<Detail> {
    let Some(own_cost) = node.self_cost else {
        return if node.operation.is_read() || node.operation == PlanOperation::Result {
            Vec::new()
        } else {
            vec![detail("cost", Message::key("query_plan.details.cost_included"))]
        };
    };

    if own_cost <= 0.0 && !node.operation.is_read() {
        return Vec::new();
    }

    let value = match node.cost_share {
        None => number(own_cost, NumberFormat::Decimal),
        Some(share) => Message::with(
            "query_plan.details.cost_share",
            [
                ("cost", Param::decimal(own_cost)),
                ("share", Param::number(share, NumberFormat::Percent)),
            ],
        ),
    };

    match node.before.as_ref().and_then(|before| before.self_cost) {
        Some(before) if (before - own_cost).abs() >= 0.01 => vec![Detail {
            tone: Some(if own_cost < before { "good" } else { "danger" }.to_owned()),
            ..detail(
                "self_cost",
                Message::with(
                    "query_plan.details.with_before",
                    [("value", Param::message(value)), ("before", Param::decimal(before))],
                ),
            )
        }],
        _ => vec![detail("self_cost", value)],
    }
}

fn rows_with_before(rows: i64, before: Option<i64>) -> Message {
    match before {
        None => number(rows as f64, NumberFormat::Rows),
        Some(before) => Message::with(
            "query_plan.details.with_before",
            [
                ("value", Param::message(number(rows as f64, NumberFormat::Rows))),
                ("before", Param::rows(before)),
            ],
        ),
    }
}

/// A number alone, written by the reader in its language.
fn number(number: f64, format: NumberFormat) -> Message {
    Message::with("query_plan.details.number", [("number", Param::number(number, format))])
}

/// A value of a parameter as PHP's var_export writes it: texts quoted, NULL in capitals.
fn exported(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_owned(),
        Value::String(text) => format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'")),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        other => other.to_string(),
    }
}
