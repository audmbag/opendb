use std::path::PathBuf;

use app::ai::instructions::AccessMode;
use app::ai::tools::Toolbox;
use app::cloning::connection::Database;
use app::models::{
    ConnectionSettings, Conversation, ConversationMessage, Driver, DriverConfig, MessagePart, QueryPlan, Role,
    ToolPart, ToolState, User,
};
use app::ssh::Tunnels;
use app::tables::Schemas;
use laravel::db::Json as JsonColumn;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

fn settings(driver: Driver, database: &str) -> ConnectionSettings {
    ConnectionSettings {
        driver,
        host: None,
        port: None,
        username: None,
        password: None,
        database: database.to_owned(),
        ssh: None,
        trusted_host_key: None,
    }
}

/// A SQLite shop: two customers and three orders, the orders read by their note without any index.
async fn shop_database() -> laravel::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut shop = Database::open(&settings(Driver::Sqlite, &path.to_string_lossy()), &tunnels, true).await?;

    for statement in [
        "create table customers (id integer primary key, name text)",
        "create table orders (id integer primary key, customer_id integer not null references customers (id), \
         total real not null, note text)",
        "insert into customers (id, name) values (1, 'Ada'), (2, 'Alan')",
        "insert into orders (id, customer_id, total, note) values (1, 1, 10.5, 'paid'), (2, 1, 20, null), \
         (3, 2, 30, 'gift')",
    ] {
        shop.execute(statement).await?;
    }

    shop.close().await;

    Ok(path)
}

async fn shop_config() -> laravel::Result<DriverConfig> {
    let database = shop_database().await?;

    create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: database.to_string_lossy().into_owned(),
        disabled_tables: vec!["customers".to_owned()],
    })
    .await
}

async fn conversation(user: &User, config: &DriverConfig) -> laravel::Result<Conversation> {
    create!(Conversation {
        user_id: user.id,
        project_id: config.project_id,
        title: Some("Plans".to_string()),
    })
    .await
}

/// The tools of an answer, in the conversation when there is one.
async fn toolbox(config: &DriverConfig, conversation: Option<&Conversation>) -> laravel::Result<Toolbox> {
    let tools = Toolbox::new(
        AccessMode::ReadOnly,
        Some(config.clone()),
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    );

    Ok(match conversation {
        Some(conversation) => tools.in_conversation(conversation.id),
        None => tools,
    })
}

async fn explain(tools: &mut Toolbox, query: &str, bindings: Value) -> laravel::Result<Value> {
    Ok(serde_json::from_str(
        &tools
            .call("ExplainQuery", &json!({ "query": query, "bindings": bindings }))
            .await,
    )?)
}

#[laravel::test]
async fn the_agent_reads_a_summary_of_the_plan_and_the_plan_is_stored(_app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let conversation = conversation(&user, &config).await?;
    let mut tools = toolbox(&config, Some(&conversation)).await?;

    let summary = explain(
        &mut tools,
        "SELECT * FROM orders WHERE note = :note",
        json!({ "note": "gift" }),
    )
    .await?;

    assert_eq!(summary["success"], true, "{summary}");
    assert_eq!(summary["driver"], "sqlite");
    assert_eq!(summary["totalCost"], Value::Null);
    assert_eq!(summary["steps"], json!(["1. Full scan of orders, filter note = :note"]));
    assert_eq!(
        summary["alerts"],
        json!([{
            "code": "FULL_SCAN",
            "severity": "danger",
            "table": "orders",
            "columns": ["note"],
            "message": "Full scan of orders to filter on note",
        }])
    );
    assert_eq!(summary["existingIndexes"], json!({ "orders": ["primary (id)"] }));
    assert_eq!(summary["comparison"], Value::Null);

    let plan = QueryPlan::find(summary["planId"].as_str().unwrap().parse::<laravel::str::Ulid>()?)
        .await?
        .expect("the plan is stored");
    let operations: Vec<&str> = plan.payload["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|node| node["operation"].as_str())
        .collect();

    assert_eq!(plan.conversation_id, Some(conversation.id));
    assert_eq!(plan.payload["query"], "SELECT * FROM orders WHERE note = :note");
    assert_eq!(plan.payload["bindings"], json!({ "note": "gift" }));
    assert_eq!(operations, ["result", "full_scan"]);

    let lookup = explain(&mut tools, "SELECT * FROM orders WHERE id = :id", json!({ "id": 1 })).await?;

    assert_eq!(lookup["alerts"], json!([]));
    assert_eq!(
        lookup["steps"],
        json!(["1. Unique lookup on the index PRIMARY KEY of orders"])
    );

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn the_next_plan_of_the_same_query_is_compared_once_an_index_is_created(
    _app: Application,
) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let conversation = conversation(&user, &config).await?;
    let mut tools = toolbox(&config, Some(&conversation)).await?;
    let first = explain(
        &mut tools,
        "SELECT * FROM orders WHERE note = :note",
        json!({ "note": "gift" }),
    )
    .await?;

    tools.close().await;

    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut shop = Database::open(&config.settings(), &tunnels, false).await?;
    shop.execute("create index orders_note_index on orders (note)").await?;
    shop.close().await;

    let mut tools = toolbox(&config, Some(&conversation)).await?;
    let second = explain(
        &mut tools,
        "select *\n  from orders where note = :note",
        json!({ "note": "paid" }),
    )
    .await?;

    assert_eq!(
        second["comparison"],
        json!({
            "previousPlanId": first["planId"],
            "costBefore": null,
            "costAfter": null,
            "costChange": null,
            "rowsReadBefore": 0,
            "rowsReadAfter": 0,
            "resolvedAlerts": ["FULL_SCAN on orders"],
            "remainingAlerts": [],
            "newAlerts": [],
        })
    );
    assert_eq!(
        second["existingIndexes"],
        json!({ "orders": ["primary (id)", "orders_note_index (note)"] })
    );

    tools.close().await;

    let mut outside = toolbox(&config, None).await?;
    explain(
        &mut outside,
        "SELECT * FROM orders WHERE note = :note",
        json!({ "note": "gift" }),
    )
    .await?;
    let again = explain(
        &mut outside,
        "SELECT * FROM orders WHERE note = :note",
        json!({ "note": "gift" }),
    )
    .await?;

    assert_eq!(
        again["comparison"],
        Value::Null,
        "a plan out of a conversation is never compared"
    );

    outside.close().await;

    Ok(())
}

#[laravel::test]
async fn a_query_that_is_not_a_readable_select_has_no_plan(_app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let conversation = conversation(&user, &config).await?;
    let mut tools = toolbox(&config, Some(&conversation)).await?;

    for query in [
        "EXPLAIN ANALYZE DELETE FROM orders",
        "DELETE FROM orders",
        "SELECT 1; DELETE FROM orders",
    ] {
        let refused = explain(&mut tools, query, json!({})).await?;

        assert_eq!(refused["success"], false, "{query}");
        assert_eq!(refused["error"], "not_select", "{query}: {refused}");
    }

    let unknown = explain(&mut tools, "SELECT * FROM invoices", json!({})).await?;

    assert_eq!(unknown["error"], "unknown_table", "{unknown}");
    assert!(unknown["message"].as_str().unwrap().contains("invoices"));

    let hidden = explain(&mut tools, "SELECT * FROM customers", json!({})).await?;

    assert_eq!(hidden["error"], "hidden_table", "{hidden}");

    let rows: Value = serde_json::from_str(
        &tools
            .call(
                "ReadQuery",
                &json!({ "query": "select count(*) as n from orders", "bindings": {} }),
            )
            .await,
    )?;

    assert_eq!(rows, json!([{ "n": 3 }]));
    assert_eq!(QueryPlan::query().count().await?, 0);

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn the_page_reads_the_plan_stored_by_a_call_of_the_conversation(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let conversation = conversation(&user, &config).await?;
    let mut tools = toolbox(&config, Some(&conversation)).await?;
    let output = tools
        .call(
            "ExplainQuery",
            &json!({ "query": "SELECT * FROM orders WHERE note = :note", "bindings": { "note": "gift" } }),
        )
        .await;

    tools.close().await;

    let summary: Value = serde_json::from_str(&output)?;

    create!(ConversationMessage {
        conversation_id: conversation.id,
        role: Role::Assistant,
        parts: JsonColumn(vec![MessagePart::Tool(ToolPart {
            kind: "tool-ExplainQuery".to_owned(),
            tool_call_id: "call-plan".to_owned(),
            state: ToolState::OutputAvailable,
            input: json!({ "query": "SELECT * FROM orders WHERE note = :note", "bindings": { "note": "gift" } }),
            output: Some(output),
            error_text: None,
            approval: None,
        })]),
    })
    .await?;

    let url = format!(
        "/conversations/{}/tool-calls/call-plan/artifact/explain",
        conversation.id
    );
    let response = app.get(&url).acting_as(&user).await;
    let body: Value = serde_json::from_str(&response.text())?;
    let plan = &body["data"];

    response.assert_ok();
    assert_eq!(plan["planId"], summary["planId"]);
    assert_eq!(plan["driver"], "sqlite");
    assert_eq!(plan["query"], "SELECT * FROM orders WHERE note = :note");
    assert_eq!(plan["nodes"][1]["operation"], "full_scan");
    assert_eq!(plan["nodes"][1]["alerts"][0]["code"], "FULL_SCAN");
    assert_eq!(
        plan["nodes"][1]["condition"],
        json!({ "label": { "key": "query_plan.conditions.filter", "params": {} }, "value": "note = :note" })
    );
    assert!(plan["createdAt"].is_string(), "{plan}");
    assert!(plan["fingerprint"].is_string());

    let stranger = User::factory().root().create().await?;

    app.get(&url).acting_as(&stranger).await.assert_not_found();
    app.get(format!(
        "/conversations/{}/tool-calls/missing/artifact/explain",
        conversation.id
    ))
    .acting_as(&user)
    .await
    .assert_not_found();

    Ok(())
}

/// The servers of the tests, started apart: `docker run` of MySQL 8 on 53306, MariaDB on 53307 and PostgreSQL 16 on
/// 55432, their password `secret`.
fn server(driver: Driver, database: &str) -> ConnectionSettings {
    let (port, username) = match driver {
        Driver::Mysql => ("53306", "root"),
        Driver::Mariadb => ("53307", "root"),
        _ => ("55432", "postgres"),
    };

    ConnectionSettings {
        host: Some("127.0.0.1".to_owned()),
        port: Some(port.to_owned()),
        username: Some(username.to_owned()),
        password: Some("secret".to_owned()),
        ..settings(driver, database)
    }
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers of the tests"]
async fn every_engine_explains_a_join_filtered_on_a_column_without_index(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let user = User::factory().root().create().await?;

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_plans_{}", laravel::str::ulid().to_string().to_lowercase());
        let settings = server(driver, &name);

        app::cloning::connection::create_database(&settings, &tunnels).await?;

        let mut database = Database::open(&settings, &tunnels, false).await?;
        for statement in [
            "create table customers (id int primary key, name varchar(40))",
            "create table orders (id int primary key, customer_id int not null, status varchar(20), total int)",
            "insert into customers values (1, 'Ada'), (2, 'Alan')",
            "insert into orders values (1, 1, 'paid', 10), (2, 1, 'pending', 20), (3, 2, 'paid', 30)",
        ] {
            database.execute(statement).await?;
        }
        database.close().await;

        let config = create!(DriverConfig::factory() {
            driver_id: driver,
            host: settings.host.clone(),
            port: settings.port.clone(),
            username: settings.username.clone(),
            password: settings.password.clone(),
            database: name.clone(),
        })
        .await?;
        let conversation = conversation(&user, &config).await?;
        let mut tools = toolbox(&config, Some(&conversation)).await?;

        let summary = explain(
            &mut tools,
            "SELECT o.id, c.name FROM orders o JOIN customers c ON c.id = o.customer_id \
             WHERE o.status = :status ORDER BY o.total DESC",
            json!({ "status": "paid" }),
        )
        .await?;

        assert_eq!(summary["success"], true, "{driver:?}: {summary}");
        assert_eq!(
            summary["driver"],
            driver.name().to_lowercase().replace("postgresql", "pgsql"),
            "{driver:?}"
        );
        assert!(
            !summary["steps"].as_array().unwrap().is_empty(),
            "{driver:?}: {summary}"
        );
        assert!(
            summary["alerts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|alert| alert["code"] == "FULL_SCAN" && alert["table"] == "orders"),
            "{driver:?}: {summary}"
        );

        let plan = QueryPlan::find(summary["planId"].as_str().unwrap().parse::<laravel::str::Ulid>()?)
            .await?
            .expect("the plan is stored");

        assert!(
            plan.payload["raw"].is_object() || plan.payload["raw"].is_array(),
            "{driver:?}"
        );
        assert!(
            plan.payload["classic"]["rows"].is_array() || plan.payload["classic"]["text"].is_string(),
            "{driver:?}: {}",
            plan.payload["classic"]
        );

        tools.close().await;

        let mut server = Database::open(
            &ConnectionSettings {
                database: if driver == Driver::Pgsql { "postgres" } else { "mysql" }.to_owned(),
                ..settings.clone()
            },
            &tunnels,
            false,
        )
        .await?;
        let quoted = app::cloning::connection::quote(app::cloning::schema::Family::of(driver), &name);
        server.execute(&format!("drop database {quoted}")).await?;
        server.close().await;
    }

    Ok(())
}
