use std::path::PathBuf;

use app::ai::instructions::AccessMode;
use app::ai::tools::Toolbox;
use app::cloning::connection::Database;
use app::models::{
    ConnectionSettings, Conversation, ConversationMessage, Driver, DriverConfig, MessagePart, Role, ToolPart,
    ToolState, User,
};
use app::ssh::Tunnels;
use app::tables::Schemas;
use laravel::db::Json as JsonColumn;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

/// A SQLite shop: two customers, three orders, and a secret note on the first customer.
async fn shop_database() -> laravel::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let settings = ConnectionSettings {
        driver: Driver::Sqlite,
        host: None,
        port: None,
        username: None,
        password: None,
        database: path.to_string_lossy().into_owned(),
        ssh: None,
        trusted_host_key: None,
    };
    let mut shop = Database::open(&settings, &tunnels, true).await?;

    for statement in [
        "create table customers (id integer primary key, email varchar(80) not null unique, name text)",
        "create table orders (id integer primary key, customer_id integer not null references customers (id), \
         total real not null, status varchar(20), note text)",
        "create table notes (id integer primary key, customer_id integer references customers (id), body text)",
        "insert into customers (id, email, name) values (1, 'ada@example.com', 'Ada'), (2, 'alan@example.com', null)",
        "insert into orders (id, customer_id, total, status, note) values (1, 1, 10.5, 'paid', 'a, \"quoted\" note'), \
         (2, 1, 20, 'paid', null), (3, 2, 30, 'cancelled', null)",
        "insert into notes (id, customer_id, body) values (1, 1, 'secret')",
    ] {
        shop.execute(statement).await?;
    }

    shop.close().await;

    Ok(path)
}

/// The connection of a project to the shop, its notes hidden from the agent.
async fn shop_config() -> laravel::Result<DriverConfig> {
    let database = shop_database().await?;

    create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: database.to_string_lossy().into_owned(),
        disabled_tables: vec!["notes".to_owned()],
    })
    .await
}

async fn toolbox(config: DriverConfig) -> laravel::Result<Toolbox> {
    Ok(Toolbox::new(
        AccessMode::ReadOnly,
        Some(config),
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    ))
}

async fn call(tools: &mut Toolbox, tool: &str, arguments: Value) -> laravel::Result<Value> {
    Ok(serde_json::from_str(&tools.call(tool, &arguments).await)?)
}

/// The output of a display without the note telling the agent it does not see the values, which every success holds.
fn without_note(mut output: Value) -> Value {
    let note = output.as_object_mut().and_then(|fields| fields.remove("note"));

    assert!(
        note.as_ref()
            .and_then(Value::as_str)
            .is_some_and(|note| note.contains("ReadQuery")),
        "the display should tell the agent it does not see the values: {output}"
    );

    output
}

/// A conversation of the user in the project, holding the calls the agent made, each one answered.
async fn conversation_with_calls(
    user: &User,
    config: &DriverConfig,
    calls: &[(&str, &str, Value)],
) -> laravel::Result<Conversation> {
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: config.project_id,
        title: Some("Aperçus".to_string()),
    })
    .await?;

    let parts = calls
        .iter()
        .map(|(tool, id, input)| {
            MessagePart::Tool(ToolPart {
                kind: format!("tool-{tool}"),
                tool_call_id: (*id).to_owned(),
                state: ToolState::OutputAvailable,
                input: input.clone(),
                output: Some(r#"{"success":true}"#.to_owned()),
                error_text: None,
                approval: None,
            })
        })
        .collect();

    create!(ConversationMessage {
        conversation_id: conversation.id,
        role: Role::Assistant,
        parts: JsonColumn(parts),
    })
    .await?;

    Ok(conversation)
}

#[laravel::test]
async fn the_artifact_tools_tell_the_agent_what_is_shown_without_the_values(_app: Application) -> laravel::Result<()> {
    let mut tools = toolbox(shop_config().await?).await?;

    let results = call(
        &mut tools,
        "ShowQueryResults",
        json!({ "query": "select id, total from orders where status = :status", "bindings": { "status": "nobody" }, "title": "Orders" }),
    )
    .await?;
    // A query without rows still names its columns.
    assert_eq!(
        without_note(results),
        json!({ "success": true, "title": "Orders", "columns": ["id", "total"], "totalRows": 0 })
    );

    let chart = call(
        &mut tools,
        "ShowChart",
        json!({ "query": "select status, sum(total) as amount from orders group by status", "bindings": {}, "chartType": "bar", "xColumn": "status", "yColumns": ["amount"] }),
    )
    .await?;
    assert_eq!(chart["success"], true);
    assert_eq!(chart["totalRows"], 2);
    assert_eq!(chart["truncated"], false);

    let missing_column = call(
        &mut tools,
        "ShowChart",
        json!({ "query": "select status from orders", "bindings": {}, "chartType": "bar", "xColumn": "status", "yColumns": ["amount"] }),
    )
    .await?;
    assert_eq!(missing_column["success"], false);
    assert!(
        missing_column["error"]
            .as_str()
            .unwrap()
            .contains("Columns missing from the query result: amount")
    );

    let kpis = call(
        &mut tools,
        "ShowKpis",
        json!({ "kpis": [{ "label": "Revenue", "query": "select sum(total) from orders", "bindings": {}, "format": "currency" }] }),
    )
    .await?;
    assert_eq!(kpis["success"], false);
    assert!(kpis["error"].as_str().unwrap().contains("give its currency"));

    assert_eq!(
        without_note(call(&mut tools, "ProfileTable", json!({ "tableName": "orders" })).await?),
        json!({ "success": true, "table": "orders" })
    );
    assert_eq!(
        without_note(
            call(
                &mut tools,
                "ShowRecord",
                json!({ "tableName": "orders", "key": { "id": 2 } })
            )
            .await?
        ),
        json!({ "success": true, "table": "orders", "key": { "id": 2 } })
    );

    let not_found = call(
        &mut tools,
        "ShowRecord",
        json!({ "tableName": "orders", "key": { "id": 9 } }),
    )
    .await?;
    assert_eq!(not_found["success"], false);
    assert!(
        not_found["error"]
            .as_str()
            .unwrap()
            .contains("No record of the [orders] table")
    );

    // Only a SELECT is displayed, and never a hidden table.
    for (tool, arguments) in [
        (
            "ShowQueryResults",
            json!({ "query": "delete from orders", "bindings": {} }),
        ),
        (
            "ShowQueryResults",
            json!({ "query": "select * from notes", "bindings": {} }),
        ),
        ("ProfileTable", json!({ "tableName": "notes" })),
        ("ShowRecord", json!({ "tableName": "notes", "key": { "id": 1 } })),
        ("ProfileTable", json!({ "tableName": "invoices" })),
    ] {
        assert_eq!(call(&mut tools, tool, arguments).await?["success"], false, "{tool}");
    }

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn the_page_reads_the_rows_of_a_saved_call_a_page_at_a_time_or_as_csv(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let conversation = conversation_with_calls(
        &user,
        &config,
        &[(
            "ShowQueryResults",
            "call-results",
            json!({ "query": "select id, total, note from orders where customer_id = :customer", "bindings": { "customer": 1 }, "title": "Orders of Ada" }),
        )],
    )
    .await?;
    let results = format!(
        "/conversations/{}/tool-calls/call-results/artifact/results",
        conversation.id
    );

    app.get(format!("{results}?perPage=10&sort=total&direction=desc"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({
            "data": {
                "columns": ["id", "total", "note"],
                "rows": [{ "id": 2, "total": 20.0 }, { "id": 1, "total": 10.5 }],
                "total": 2,
                "page": 1,
                "perPage": 10,
            }
        }));

    app.get(format!("{results}?perPage=10&page=2"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "rows": [], "total": 2, "page": 2 } }));

    let csv = app.get(format!("{results}?format=csv")).acting_as(&user).await;
    csv.assert_ok().assert_download("orders-of-ada.csv");
    assert_eq!(
        csv.text(),
        "id,total,note\n1,10.5,\"a, \"\"quoted\"\" note\"\n2,20.0,\n"
    );

    app.get(format!("{results}?sort=customer_id"))
        .acting_as(&user)
        .header("accept", "application/json")
        .await
        .assert_unprocessable()
        .assert_invalid(&["query"]);

    // The call of another tool, or of a conversation of another user, shows nothing.
    app.get(format!(
        "/conversations/{}/tool-calls/call-results/artifact/chart",
        conversation.id
    ))
    .acting_as(&user)
    .await
    .assert_not_found();
    app.get(results)
        .acting_as(&User::factory().root().create().await?)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn the_cards_and_the_points_of_a_saved_call_are_computed(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let conversation = conversation_with_calls(
        &user,
        &config,
        &[
            (
                "ShowKpis",
                "call-kpis",
                json!({ "kpis": [
                    { "label": "Revenue", "query": "select sum(total) from orders", "bindings": {}, "format": "currency", "currency": "eur" },
                    { "label": "Orders", "query": "select id from orders", "bindings": {}, "format": "number", "unit": "orders" },
                ] }),
            ),
            (
                "ShowChart",
                "call-chart",
                json!({ "query": "select status, sum(total) as amount from orders group by status order by status", "bindings": {}, "chartType": "pie", "xColumn": "status", "yColumns": ["amount"] }),
            ),
        ],
    )
    .await?;

    app.get(format!(
        "/conversations/{}/tool-calls/call-kpis/artifact/kpis",
        conversation.id
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json(json!({
        "data": [
            { "label": "Revenue", "format": "currency", "currency": "EUR", "value": 60.5, "error": null },
            { "label": "Orders", "unit": "orders", "value": null, "error": "{\"key\":\"ai.artifacts.single_value\"}" },
        ]
    }));

    app.get(format!(
        "/conversations/{}/tool-calls/call-chart/artifact/chart",
        conversation.id
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json(json!({
        "data": {
            "rows": [{ "status": "cancelled", "amount": 30.0 }, { "status": "paid", "amount": 30.5 }],
            "truncated": false,
        }
    }));

    Ok(())
}

#[laravel::test]
async fn a_table_is_profiled_and_a_row_shown_with_the_relations_the_agent_may_follow(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let conversation = conversation_with_calls(
        &user,
        &config,
        &[
            ("ProfileTable", "call-profile", json!({ "tableName": "customers" })),
            (
                "ShowRecord",
                "call-record",
                json!({ "tableName": "orders", "key": { "id": 1 } }),
            ),
        ],
    )
    .await?;
    let artifact =
        |call: &str, kind: &str| format!("/conversations/{}/tool-calls/{call}/artifact/{kind}", conversation.id);

    app.get(artifact("call-profile", "profile"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({
            "data": {
                "table": "customers",
                "totalRows": 2,
                "sampleSize": 2,
                "columns": [
                    { "name": "id", "key": "PK", "kind": "numeric", "nullCount": 0, "distinctCount": 2, "min": 1, "max": 2 },
                    {
                        "name": "email",
                        "key": "UQ",
                        "kind": "text",
                        "minLength": 15,
                        "maxLength": 16,
                        "averageLength": 15.5,
                        "topValues": [{ "value": "ada@example.com", "count": 1 }, { "value": "alan@example.com", "count": 1 }],
                    },
                    { "name": "name", "nullCount": 1, "nullRatio": 0.5, "distinctCount": 1 },
                ],
            }
        }));

    app.get(artifact("call-record", "record"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({
            "data": {
                "table": "orders",
                "values": { "id": 1, "status": "paid" },
                "outgoing": [{ "columns": ["customer_id"], "table": "customers", "key": { "id": 1 } }],
            }
        }));

    // The customer the order references, without its notes, hidden from the agent.
    app.get(format!(
        "{}?table=customers&key=%7B%22id%22%3A1%7D",
        artifact("call-record", "record")
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json(json!({
        "data": {
            "table": "customers",
            "incoming": [{ "table": "orders", "columns": ["customer_id"], "key": { "customer_id": 1 }, "count": 2 }],
        }
    }))
    .assert_json_count_at("data.incoming", 1);

    app.get(format!(
        "{}?table=notes&key=%7B%22id%22%3A1%7D",
        artifact("call-record", "record")
    ))
    .acting_as(&user)
    .header("accept", "application/json")
    .await
    .assert_unprocessable()
    .assert_invalid(&["query"]);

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
        driver,
        host: Some("127.0.0.1".to_owned()),
        port: Some(port.to_owned()),
        username: Some(username.to_owned()),
        password: Some("secret".to_owned()),
        database: database.to_owned(),
        ssh: None,
        trusted_host_key: None,
    }
}

/// A table holding the types the engines give each their own way.
fn items_statements(driver: Driver) -> [&'static str; 2] {
    match driver {
        Driver::Pgsql => [
            "create table items (id int primary key, label varchar(40) unique, price numeric(8,2), added_on date, \
             active boolean, data jsonb, tags text[])",
            "insert into items values (1, 'Thé', 12.50, '2026-02-03', true, '{\"a\": 1}', '{a,b}'), \
             (2, 'Café', 3.00, '2025-12-31', false, '[]', '{}'), (3, null, 7.25, null, null, null, null)",
        ],
        _ => [
            "create table items (id int primary key, label varchar(40) unique, price decimal(8,2), added_on date, \
             active boolean, data json, big bigint unsigned)",
            "insert into items values (1, 'Thé', 12.50, '2026-02-03', true, '{\"a\": 1}', 18446744073709551615), \
             (2, 'Café', 3.00, '2025-12-31', false, '[]', 0), (3, null, 7.25, null, null, null, null)",
        ],
    }
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers of the tests"]
async fn the_artifacts_read_every_engine(app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let user = User::factory().root().create().await?;

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_artifacts_{}", laravel::str::ulid().to_string().to_lowercase());
        let settings = server(driver, &name);

        app::cloning::connection::create_database(&settings, &tunnels).await?;

        let mut database = Database::open(&settings, &tunnels, false).await?;
        for statement in items_statements(driver) {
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
        let conversation = conversation_with_calls(
            &user,
            &config,
            &[
                (
                    "ShowQueryResults",
                    "call-results",
                    json!({ "query": "SELECT id, label, price FROM items WHERE price > :price", "bindings": { "price": "5" } }),
                ),
                ("ProfileTable", "call-profile", json!({ "tableName": "items" })),
                (
                    "ShowKpis",
                    "call-kpis",
                    json!({ "kpis": [{ "label": "Items", "query": "SELECT count(*) FROM items", "bindings": {}, "format": "number" }] }),
                ),
            ],
        )
        .await?;
        let artifact =
            |call: &str, kind: &str| format!("/conversations/{}/tool-calls/{call}/artifact/{kind}", conversation.id);

        let results = app
            .get(format!(
                "{}?sort=price&direction=desc&perPage=10",
                artifact("call-results", "results")
            ))
            .acting_as(&user)
            .header("accept", "application/json")
            .await;
        let body: Value = serde_json::from_str(&results.text())?;
        let ids: Vec<i64> = body["data"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["id"].as_i64())
            .collect();
        assert_eq!(ids, [1, 3], "{driver:?}: {}", results.text());
        assert_eq!(body["data"]["columns"], json!(["id", "label", "price"]), "{driver:?}");
        assert_eq!(body["data"]["total"], 2, "{driver:?}");

        let profile = app
            .get(artifact("call-profile", "profile"))
            .acting_as(&user)
            .header("accept", "application/json")
            .await;
        let body: Value = serde_json::from_str(&profile.text())?;
        let columns = &body["data"]["columns"];
        assert_eq!(body["data"]["totalRows"], 3, "{driver:?}: {}", profile.text());
        assert_eq!(columns[1]["key"], "UQ", "{driver:?}");
        assert_eq!(columns[1]["kind"], "text", "{driver:?}");
        assert_eq!(columns[1]["nullCount"], 1, "{driver:?}");
        assert_eq!(columns[1]["maxLength"], 4, "{driver:?}: {}", profile.text());
        assert_eq!(columns[2]["kind"], "numeric", "{driver:?}");
        assert_eq!(columns[3]["kind"], "temporal", "{driver:?}");
        assert_eq!(columns[3]["min"], "2025-12-31", "{driver:?}");
        assert_eq!(columns[5]["kind"], "other", "{driver:?}");
        assert_eq!(columns[5]["topValues"], json!([]), "{driver:?}");
        assert_eq!(columns[6]["distinctCount"], 2, "{driver:?}: {}", profile.text());

        let kpis = app
            .get(artifact("call-kpis", "kpis"))
            .acting_as(&user)
            .header("accept", "application/json")
            .await;
        let body: Value = serde_json::from_str(&kpis.text())?;
        assert_eq!(body["data"][0]["value"], 3, "{driver:?}: {}", kpis.text());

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
