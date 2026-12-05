//! The plans of each engine read from outputs of EXPLAIN saved from real servers, the same ones opendb reads.

use serde_json::{Value, json};

use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::guards;
use crate::models::Driver;
use crate::query_plan::clauses::SqlClauses;
use crate::query_plan::message::{Message, Param};
use crate::query_plan::parsers::{self, ExplainOutput};
use crate::query_plan::plan::{Classic, Condition, Plan, PlanOperation};
use crate::query_plan::{PreviousPlan, analyze, summarizer};

fn fixture(name: &str) -> (ExplainOutput, String) {
    let text = std::fs::read_to_string(format!(
        "{}/tests/fixtures/query-plans/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("the fixture exists");
    let fixture: Value = serde_json::from_str(&text).expect("the fixture is JSON");
    let output = ExplainOutput {
        raw: fixture["raw"].clone(),
        classic: serde_json::from_value(fixture["classic"].clone()).unwrap_or_default(),
        version: fixture["version"].as_str().unwrap_or_default().to_owned(),
        table_rows: serde_json::from_value(fixture["tableRows"].clone()).unwrap_or_default(),
    };

    (output, fixture["query"].as_str().unwrap_or_default().to_owned())
}

fn query(sql: &str) -> BoundQuery {
    let bindings = if sql.contains(":days") {
        json!({ "days": 7 })
    } else {
        json!({})
    };

    BoundQuery::new(sql, Some(&bindings)).expect("the query binds its parameters")
}

fn parse(driver: Driver, output: &ExplainOutput, sql: &str) -> Plan {
    let query = query(sql);
    let clauses = SqlClauses::new(query.text(), guards::statement(&query, driver).as_ref());

    parsers::parse(driver, output, &clauses)
}

fn operations(plan: &Plan) -> Vec<&'static str> {
    plan.nodes.iter().map(|node| node.operation.value()).collect()
}

fn condition(plan: &Plan, index: usize) -> Option<String> {
    plan.nodes[index]
        .condition
        .as_ref()
        .map(|condition| condition.value.clone())
}

fn text(message: &Option<Message>) -> Option<String> {
    message.as_ref().map(Message::english)
}

/// The lines of EXPLAIN QUERY PLAN: id, parent and detail.
fn sqlite_output(rows: &[(i64, i64, &str)]) -> ExplainOutput {
    ExplainOutput {
        raw: Value::Array(
            rows.iter()
                .map(|(id, parent, detail)| json!({ "id": id, "parent": parent, "notused": 0, "detail": detail }))
                .collect(),
        ),
        classic: Classic::default(),
        version: "3.45.1".to_owned(),
        ..ExplainOutput::default()
    }
}

#[test]
fn mysql_reads_a_grouped_full_scan_with_the_cost_of_the_read_and_the_group_key_of_the_query() {
    let (output, sql) = fixture("mysql-group-full-scan");
    let plan = parse(Driver::Mysql, &output, &sql);
    let scan = &plan.nodes[2];

    assert_eq!(operations(&plan), ["result", "group", "full_scan"]);
    assert_eq!(plan.driver_label, "MySQL 8.0");
    assert_eq!(plan.nodes[0].cost, Some(6059.25));
    assert_eq!(text(&plan.nodes[1].subtitle).as_deref(), Some("GROUP BY product_id"));
    assert_eq!(
        plan.nodes[1].output_label,
        Some(Message::with(
            "query_plan.output.one_row_per",
            [("key", Param::text("product_id"))]
        ))
    );
    assert_eq!(plan.nodes[1].facts.temporary, Some(true));
    assert_eq!(scan.parent_id.as_deref(), Some(plan.nodes[1].id.as_str()));
    assert_eq!(scan.table.as_deref(), Some("product_views"));
    assert_eq!(scan.badge, Some(Message::key("query_plan.badges.no_index")));
    assert_eq!(
        (scan.rows_examined, scan.estimated_rows, scan.self_cost, scan.cost_share),
        (Some(60030), Some(20008), Some(6059.25), Some(1.0))
    );
    assert_eq!(
        scan.condition,
        Some(Condition::new(
            "query_plan.conditions.filter",
            "viewed_at >= (now() - interval 7 day)"
        ))
    );
}

#[test]
fn mysql_reads_a_covering_range_scan_on_an_index() {
    let (output, sql) = fixture("mysql-group-range-scan");
    let plan = parse(Driver::Mysql, &output, &sql);
    let scan = plan.nodes.last().unwrap();

    assert_eq!(scan.operation, PlanOperation::RangeScan);
    assert_eq!(scan.index.as_deref(), Some("idx_product_views_viewed_at_product_id"));
    assert_eq!(scan.badge, Some(Message::key("query_plan.badges.covering_index")));
    assert_eq!(scan.rows_examined, Some(8412));
}

#[test]
fn mysql_joins_the_tables_of_a_nested_loop_in_execution_order_the_inner_one_through_the_join_key() {
    let (output, sql) = fixture("mysql-join-filesort");
    let plan = parse(Driver::Mysql, &output, &sql);

    assert_eq!(
        operations(&plan),
        ["result", "sort", "nested_loop", "full_scan", "unique_lookup"]
    );
    assert_eq!(text(&plan.nodes[1].subtitle).as_deref(), Some("o.total"));
    assert_eq!(plan.nodes[1].facts.filesort, Some(true));
    assert_eq!(condition(&plan, 2).as_deref(), Some("c.id = o.customer_id"));
    assert_eq!(
        plan.nodes[3].badge,
        Some(Message::key("query_plan.badges.no_usable_index"))
    );
    assert_eq!(
        condition(&plan, 3).as_deref(),
        Some("(o.status = 'paid') and (o.customer_id is not null)")
    );
    assert_eq!(plan.nodes[4].table.as_deref(), Some("customers"));
    assert_eq!(
        (plan.nodes[4].rows_examined, plan.nodes[4].self_cost),
        (Some(188), Some(109.9))
    );
}

#[test]
fn mysql_keeps_an_access_type_it_does_not_know_as_a_step_named_after_it() {
    let (mut output, sql) = fixture("mysql-group-full-scan");

    output.raw["query_block"]["grouping_operation"]["table"]["access_type"] = json!("skip_scan");

    let plan = parse(Driver::Mysql, &output, &sql);
    let scan = plan.nodes.last().unwrap();

    assert_eq!(
        (scan.operation, scan.label.english()),
        (PlanOperation::Other, "skip_scan".to_owned())
    );
}

#[test]
fn mysql_recognizes_the_second_version_of_its_json_by_its_root_operation() {
    assert!(parsers::mysql_v2_supports(&fixture("mysql-v2-hash-join").0.raw));
    assert!(!parsers::mysql_v2_supports(&fixture("mysql-group-full-scan").0.raw));
}

#[test]
fn mysql_v2_reads_a_hash_join_and_folds_each_filter_into_the_scan_below_it() {
    let (output, sql) = fixture("mysql-v2-hash-join");
    let plan = parse(Driver::Mysql, &output, &sql);
    let orders = &plan.nodes[2];

    assert_eq!(operations(&plan), ["result", "hash_join", "full_scan", "full_scan"]);
    assert_eq!(plan.driver_label, "MySQL 8.4");
    assert_eq!(plan.nodes[0].cost, Some(1772.0));
    assert_eq!(text(&plan.nodes[1].subtitle).as_deref(), Some("c.city = o.city"));
    assert_eq!(plan.nodes[1].self_cost, Some(1665.25));
    assert_eq!(plan.nodes[3].facts.join_condition.as_deref(), Some("c.city = o.city"));
    assert_eq!(
        (orders.table.as_deref(), orders.rows_examined, orders.estimated_rows),
        (Some("orders"), Some(1000), Some(333))
    );
    assert_eq!(condition(&plan, 2).as_deref(), Some("o.total > 100"));
}

#[test]
fn mariadb_turns_the_filesort_of_a_query_grouped_without_order_by_into_the_group_step() {
    let (output, sql) = fixture("mariadb-group-join-buffer");
    let plan = parse(Driver::Mariadb, &output, &sql);
    let group = &plan.nodes[1];
    let orders = &plan.nodes[4];

    assert_eq!(
        operations(&plan),
        ["result", "group", "nested_loop", "full_scan", "full_scan"]
    );
    assert_eq!((plan.driver_label.as_str(), plan.has_costs), ("MariaDB 10.11", false));
    assert_eq!(text(&group.subtitle).as_deref(), Some("GROUP BY c.city"));
    assert_eq!((group.facts.temporary, group.facts.filesort), (Some(true), Some(true)));
    assert_eq!(condition(&plan, 2).as_deref(), Some("o.status = c.name"));
    assert_eq!(plan.nodes[3].table.as_deref(), Some("customers"));
    assert_eq!(
        (orders.table.as_deref(), orders.facts.join_buffer, orders.rows_examined),
        (Some("orders"), true, Some(50000))
    );
}

#[test]
fn postgres_reads_the_tree_with_the_own_cost_of_each_step() {
    let (output, sql) = fixture("postgres-join");
    let plan = parse(Driver::Pgsql, &output, &sql);
    let [_, limit, sort, join, orders, hash, customers] = &plan.nodes[..] else {
        panic!("the plan has seven steps");
    };

    assert_eq!(
        operations(&plan),
        ["result", "limit", "sort", "hash_join", "full_scan", "hash", "full_scan"]
    );
    assert_eq!(plan.driver_label, "PostgreSQL 16");
    assert_eq!(plan.nodes[0].cost, Some(2987.41));
    assert_eq!(
        (text(&limit.subtitle).as_deref(), limit.self_cost),
        (Some("LIMIT 20"), Some(0.0))
    );
    assert_eq!(
        (
            text(&sort.subtitle).as_deref(),
            sort.table.as_deref(),
            sort.self_cost,
            sort.cost_share
        ),
        (Some("o.created_at DESC"), Some("orders"), Some(845.31), Some(0.283))
    );
    assert_eq!(
        (text(&join.subtitle).as_deref(), join.self_cost),
        (Some("o.customer_id = c.id"), Some(406.1))
    );
    assert_eq!(hash.table.as_deref(), Some("customers"));
    assert_eq!(
        (orders.rows_examined, orders.estimated_rows),
        (Some(60000), Some(21400))
    );
    assert_eq!(orders.badge, Some(Message::key("query_plan.badges.no_usable_index")));
    assert_eq!(condition(&plan, 4).as_deref(), Some("(status)::text = 'paid'::text"));
    assert_eq!((customers.rows_examined, &customers.badge), (Some(5200), &None));
}

#[test]
fn postgres_shows_a_sub_plan_computed_for_each_row_as_a_dependent_subquery() {
    let output = ExplainOutput {
        raw: json!([{ "Plan": {
            "Node Type": "Seq Scan", "Relation Name": "customers", "Alias": "c", "Total Cost": 900.0, "Plan Rows": 10,
            "Filter": "((SubPlan 1) > 1)",
            "Plans": [{ "Node Type": "Aggregate", "Strategy": "Plain", "Parent Relationship": "SubPlan",
                "Subplan Name": "SubPlan 1", "Total Cost": 30.0, "Plan Rows": 1,
                "Plans": [{ "Node Type": "Seq Scan", "Relation Name": "orders", "Alias": "o", "Total Cost": 29.0,
                    "Plan Rows": 3, "Filter": "(customer_id = c.id)" }] }],
        } }]),
        version: "16.4".to_owned(),
        ..ExplainOutput::default()
    };
    let plan = parse(
        Driver::Pgsql,
        &output,
        "SELECT * FROM customers c WHERE (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.id) > 1",
    );

    assert_eq!(
        operations(&plan),
        ["result", "full_scan", "subquery", "group", "full_scan"]
    );
    assert_eq!(text(&plan.nodes[2].subtitle).as_deref(), Some("SubPlan 1"));
    assert!(plan.nodes[2].facts.dependent);
}

#[test]
fn sqlite_joins_sibling_reads_in_loop_order_and_sorts_their_rows_above_the_join() {
    let output = sqlite_output(&[
        (3, 0, "SCAN o"),
        (5, 0, "SEARCH c USING INTEGER PRIMARY KEY (rowid=?)"),
        (9, 0, "USE TEMP B-TREE FOR ORDER BY"),
    ]);
    let plan = parse(
        Driver::Sqlite,
        &output,
        "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.total > 3 ORDER BY o.total",
    );

    assert_eq!(
        operations(&plan),
        ["result", "sort", "nested_loop", "full_scan", "unique_lookup"]
    );
    assert_eq!((plan.driver_label.as_str(), plan.has_costs), ("SQLite 3.45", false));
    assert_eq!(text(&plan.nodes[1].subtitle).as_deref(), Some("o.total"));
    assert_eq!(text(&plan.nodes[2].subtitle).as_deref(), Some("c.rowid=?"));
    assert_eq!(
        (plan.nodes[3].table.as_deref(), condition(&plan, 3).as_deref()),
        (Some("orders"), Some("o.total > 3"))
    );
    assert_eq!(
        (plan.nodes[4].table.as_deref(), plan.nodes[4].index.as_deref()),
        (Some("customers"), Some("PRIMARY KEY"))
    );
}

#[test]
fn sqlite_nests_a_correlated_subquery_and_a_derived_table_under_the_steps_that_use_them() {
    let correlated = parse(
        Driver::Sqlite,
        &sqlite_output(&[
            (2, 0, "SCAN c"),
            (4, 0, "CORRELATED SCALAR SUBQUERY 1"),
            (7, 4, "SCAN o"),
        ]),
        "SELECT * FROM customers c WHERE (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.id) > 1",
    );
    let derived = parse(
        Driver::Sqlite,
        &sqlite_output(&[
            (2, 0, "CO-ROUTINE s"),
            (5, 2, "SCAN customers"),
            (8, 2, "USE TEMP B-TREE FOR GROUP BY"),
            (20, 0, "SCAN s"),
        ]),
        "SELECT * FROM (SELECT city, COUNT(*) n FROM customers GROUP BY city) s WHERE n > 1",
    );

    assert_eq!(
        operations(&correlated),
        ["result", "full_scan", "subquery", "full_scan"]
    );
    assert!(correlated.nodes[2].facts.dependent);
    assert_eq!(
        operations(&derived),
        ["result", "full_scan", "subquery", "group", "full_scan"]
    );
}

#[test]
fn sqlite_keeps_a_line_it_does_not_know_as_a_step_named_after_it() {
    let plan = parse(
        Driver::Sqlite,
        &sqlite_output(&[(2, 0, "BLOOM FILTER ON o (customer_id=?)")]),
        "SELECT * FROM orders o",
    );

    assert_eq!(
        (plan.nodes[1].operation, plan.nodes[1].label.english()),
        (PlanOperation::Other, "BLOOM FILTER ON o (customer_id=?)".to_owned())
    );
}

#[test]
fn the_agent_reads_a_summary_of_a_grouped_full_scan_without_the_whole_plan() {
    let (output, sql) = fixture("mysql-group-full-scan");
    let payload = analyze(
        Driver::Mysql,
        &output,
        &query(&sql),
        Some(&json!({ "days": 7 })),
        None,
        None,
    );
    let summary = summarizer::summarize("p1", &payload);

    assert_eq!(summary["totalCost"], json!(6059.25));
    assert_eq!(
        summary["steps"],
        json!([
            "1. Full scan of product_views: ~60,030 rows read, ~20,008 kept by the filter viewed_at >= (now() - interval 7 day) (100% of the cost)",
            "2. Grouping by product_id in a temporary table",
            "3. Result: 1 row per product_id",
        ])
    );
    assert_eq!(
        summary["alerts"],
        json!([
            { "code": "FULL_SCAN", "severity": "danger", "table": "product_views", "columns": ["viewed_at"], "message": "Full scan of product_views to filter on viewed_at" },
            { "code": "TEMP_TABLE", "severity": "warn", "table": "product_views", "columns": ["product_id"], "message": "Temporary table for GROUP BY product_id" },
        ])
    );
    assert_eq!(summary["comparison"], Value::Null);
    assert!(summary.get("nodes").is_none());

    let instructions = summary["instructions"].as_str().unwrap();

    assert!(instructions.contains("without creating them yourself"));
    assert!(instructions.contains("GROUP BY columns lead the index"));
}

#[test]
fn the_second_plan_of_the_same_query_is_compared_and_a_remaining_alert_stays_flagged() {
    let (first_output, sql) = fixture("mysql-group-full-scan");
    let (second_output, _) = fixture("mysql-group-range-scan");
    let bindings = json!({ "days": 7 });
    let first = analyze(Driver::Mysql, &first_output, &query(&sql), Some(&bindings), None, None);
    let previous = PreviousPlan::from_payload("p1", first);
    let second = analyze(
        Driver::Mysql,
        &second_output,
        &query(&sql),
        Some(&bindings),
        None,
        Some(previous),
    );
    let summary = summarizer::summarize("p2", &second);

    assert_eq!(
        summary["comparison"],
        json!({
            "previousPlanId": "p1",
            "costBefore": 6059.25,
            "costAfter": 1694.6,
            "costChange": "-72%",
            "rowsReadBefore": 60030,
            "rowsReadAfter": 8412,
            "resolvedAlerts": ["FULL_SCAN on product_views"],
            "remainingAlerts": ["TEMP_TABLE on product_views"],
            "newAlerts": [],
        })
    );
    assert_eq!(summary["alerts"][0]["status"], "remaining");
    assert_eq!(summary["alerts"].as_array().unwrap().len(), 1);
    assert!(
        summary["instructions"]
            .as_str()
            .unwrap()
            .contains("Do not claim that a remaining alert is gone")
    );

    let before = second.nodes[2].before.as_ref().unwrap();

    assert_eq!(
        (&before.label, before.rows_examined, before.cost),
        (
            &Message::key("query_plan.operations.full_scan"),
            Some(60030),
            Some(6059.25)
        )
    );
    assert_eq!(second.previous.as_ref().unwrap().plan_id, "p1");
}

#[test]
fn the_summary_of_a_join_of_postgres_goes_from_the_leaves_to_the_root_without_the_hash_step() {
    let (output, sql) = fixture("postgres-join");
    let payload = analyze(Driver::Pgsql, &output, &query(&sql), Some(&json!({})), None, None);
    let summary = summarizer::summarize("p1", &payload);

    assert_eq!(
        summary["steps"],
        json!([
            "1. Full scan of orders: ~60,000 rows read, ~21,400 kept by the filter (status)::text = 'paid'::text (55% of the cost)",
            "2. Full scan of customers (~5,200 rows) to build a hash table (4% of the cost, normal)",
            "3. Hash join on o.customer_id = c.id (14% of the cost)",
            "4. Sort of ~21,400 rows by o.created_at DESC (28% of the cost)",
            "5. Limit to the first 20 rows",
        ])
    );

    let alerts: Vec<(Value, Value, Value)> = summary["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|alert| (alert["code"].clone(), alert["table"].clone(), alert["columns"].clone()))
        .collect();

    assert_eq!(
        alerts,
        [
            (json!("FULL_SCAN"), json!("orders"), json!(["status"])),
            (json!("SORT"), json!("orders"), json!(["created_at"])),
        ]
    );
}
