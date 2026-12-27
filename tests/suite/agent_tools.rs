use std::path::PathBuf;

use app::ai::instructions::AccessMode;
use app::ai::tools::Toolbox;
use app::ai::tools::bindings::BoundQuery;
use app::ai::tools::statement;
use app::cloning::connection::Database;
use app::models::{
    ConnectionSettings, Conversation, Driver, DriverConfig, MessagePart, MessageStatus, Project, ToolState, User,
};
use app::ssh::Tunnels;
use app::tables::record_form::{RecordError, RecordForm};
use app::tables::{Browser, Schemas};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::support::fake_model::{FakeModel, MODEL, Script};

/// A SQLite shop: three customers, and five orders, each of a customer.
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
         total real not null, note text)",
        "insert into customers (id, email, name) values (1, 'ada@example.com', 'Ada'), (2, 'alan@example.com', 'Alan')",
        "insert into orders (id, customer_id, total, note) values (1, 1, 10.5, '50% off'), (2, 1, 20, null), \
         (3, 2, 30, 'gift')",
    ] {
        shop.execute(statement).await?;
    }

    shop.close().await;

    Ok(path)
}

/// The connection of a project to the shop, the customers being hidden from the agent when asked.
async fn shop_config(hide_customers: bool) -> laravel::Result<DriverConfig> {
    let database = shop_database().await?;
    let disabled_tables: Vec<String> = if hide_customers {
        vec!["customers".to_owned()]
    } else {
        Vec::new()
    };

    create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: database.to_string_lossy().into_owned(),
        disabled_tables: disabled_tables,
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

#[laravel::test]
async fn the_schema_tools_describe_only_the_tables_the_agent_may_see(_app: Application) -> laravel::Result<()> {
    let mut tools = toolbox(shop_config(true).await?).await?;

    assert_eq!(
        tools.call("ListTables", &json!({})).await,
        r#"["orders: 4 columns, has PK, 0 FKs"]"#
    );

    let focused: Value = serde_json::from_str(
        &tools
            .call(
                "FocusTable",
                &json!({ "tableName": "orders", "withRelatedTables": true }),
            )
            .await,
    )?;
    assert_eq!(focused.as_array().map(Vec::len), Some(1));
    assert_eq!(focused[0]["name"], "orders");
    assert_eq!(focused[0]["primary_key"], json!(["id"]));
    assert_eq!(focused[0]["foreign_keys"], json!([]));

    assert!(
        tools
            .call("FocusTable", &json!({ "tableName": "customers" }))
            .await
            .contains("disabled for the agent")
    );
    assert!(
        tools
            .call("FocusTable", &json!({ "tableName": "invoices" }))
            .await
            .contains("The [invoices] table does not exist")
    );

    let schema = tools.call("DatabaseSchema", &json!({})).await;
    assert!(schema.contains(r#""name":"orders""#) && !schema.contains("customers"));

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn focusing_a_table_loads_the_tables_related_to_it_in_both_directions(_app: Application) -> laravel::Result<()> {
    let mut tools = toolbox(shop_config(false).await?).await?;

    let focused: Value = serde_json::from_str(
        &tools
            .call(
                "FocusTable",
                &json!({ "tableName": "customers", "withRelatedTables": true }),
            )
            .await,
    )?;
    let names: Vec<&str> = focused
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|table| table["name"].as_str())
        .collect();
    assert_eq!(names, ["customers", "orders"]);
    assert_eq!(focused[1]["foreign_keys"][0]["references_table"], "customers");

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn the_diagram_tool_names_the_tables_it_shows_but_those_hidden_from_the_agent(
    _app: Application,
) -> laravel::Result<()> {
    let mut tools = toolbox(shop_config(false).await?).await?;

    let whole: Value = serde_json::from_str(&tools.call("ShowSchemaDiagram", &json!({ "focusedTable": null })).await)?;
    assert_eq!(
        whole,
        json!({
            "success": true,
            "focusedTable": null,
            "withRelatedTables": false,
            "displayedTables": ["customers", "orders"],
            "displayedTablesCount": 2,
        })
    );

    let focused: Value = serde_json::from_str(
        &tools
            .call(
                "ShowSchemaDiagram",
                &json!({ "focusedTable": { "tableName": "orders", "withRelatedTables": true } }),
            )
            .await,
    )?;
    assert_eq!(focused["displayedTables"], json!(["customers", "orders"]));

    let missing: Value = serde_json::from_str(
        &tools
            .call(
                "ShowSchemaDiagram",
                &json!({ "focusedTable": { "tableName": "orders" } }),
            )
            .await,
    )?;
    assert_eq!(missing["success"], false);

    tools.close().await;

    let mut tools = toolbox(shop_config(true).await?).await?;

    let whole: Value = serde_json::from_str(&tools.call("ShowSchemaDiagram", &json!({})).await)?;
    assert_eq!(whole["displayedTables"], json!(["orders"]));

    let focused: Value = serde_json::from_str(
        &tools
            .call(
                "ShowSchemaDiagram",
                &json!({ "focusedTable": { "tableName": "orders", "withRelatedTables": true } }),
            )
            .await,
    )?;
    assert_eq!(focused["displayedTables"], json!(["orders"]));

    let hidden: Value = serde_json::from_str(
        &tools
            .call(
                "ShowSchemaDiagram",
                &json!({ "focusedTable": { "tableName": "customers", "withRelatedTables": false } }),
            )
            .await,
    )?;
    assert_eq!(hidden["success"], false);

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn a_read_query_gives_its_rows_and_refuses_what_could_write(_app: Application) -> laravel::Result<()> {
    let mut tools = toolbox(shop_config(true).await?).await?;

    let rows: Value = serde_json::from_str(
        &tools
            .call(
                "ReadQuery",
                &json!({ "query": "SELECT id, total, note FROM orders WHERE total > :min ORDER BY id", "bindings": { "min": 15 } }),
            )
            .await,
    )?;
    assert_eq!(
        rows,
        json!([{ "id": 2, "total": 20.0, "note": null }, { "id": 3, "total": 30.0, "note": "gift" }])
    );

    assert_eq!(
        tools
            .call(
                "ReadQuery",
                &json!({ "query": "SELECT id FROM orders WHERE id = ?", "bindings": "[42]" })
            )
            .await,
        "[]"
    );

    let truncated = tools
        .call(
            "ReadQuery",
            &json!({
                "query": "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 250) SELECT x FROM n",
                "bindings": {},
            }),
        )
        .await;
    assert!(truncated.ends_with("(Result truncated to 200 rows.)"));
    assert!(truncated.contains(r#"{"x":200}"#) && !truncated.contains(r#"{"x":201}"#));

    assert!(
        tools
            .call("ReadQuery", &json!({ "query": "DELETE FROM orders", "bindings": {} }))
            .await
            .contains("only SELECT, WITH, EXPLAIN, SHOW and DESCRIBE")
    );
    assert!(
        tools
            .call(
                "ReadQuery",
                &json!({ "query": "SELECT * FROM orders JOIN customers ON customers.id = customer_id", "bindings": {} })
            )
            .await
            .contains("[customers] table, disabled for the agent")
    );
    assert!(
        tools
            .call(
                "ReadQuery",
                &json!({ "query": "SELECT nope FROM orders", "bindings": {} })
            )
            .await
            .contains("no such column: nope")
    );

    // A refused query leaves the connection reading only, the next one runs.
    assert_eq!(
        tools
            .call(
                "ReadQuery",
                &json!({ "query": "SELECT count(*) AS orders FROM orders", "bindings": {} })
            )
            .await,
        r#"[{"orders":3}]"#
    );

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn the_agent_calls_a_tool_then_answers_from_what_it_read(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        tool_call: Some(("ListTables", "{}")),
        text: vec!["Il y a une table."],
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let config = shop_config(true).await?;
    let project = Project::find_or_fail(config.project_id).await?;
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: Some("Tables".to_string()),
    })
    .await?;
    let chat = |text: &str| {
        json!({
            "messages": [{ "id": "page-message", "role": "user", "parts": [{ "type": "text", "text": text }] }],
            "trigger": "submit-message",
            "provider": "fake",
            "model": MODEL,
        })
    };

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(chat("Quelles tables ?"))
        .await
        .assert_ok()
        .assert_see_in_order(&[
            r#""type":"tool-input-start""#,
            r#""toolName":"ListTables""#,
            r#""type":"tool-input-available""#,
            r#""type":"tool-output-available""#,
            "orders: 4 columns",
            r#""type":"finish-step""#,
            r#""type":"start-step""#,
            r#""delta":"Il y a une table.""#,
            r#""type":"finish""#,
        ]);

    let messages = conversation.messages().await?;
    let MessagePart::Tool(call) = &messages[1].parts[0] else {
        panic!("the answer starts with the tool call: {:?}", messages[1].parts);
    };
    assert_eq!(call.kind, "tool-ListTables");
    assert_eq!(call.state, ToolState::OutputAvailable);
    assert_eq!(call.output.as_deref(), Some(r#"["orders: 4 columns, has PK, 0 FKs"]"#));
    assert_eq!(messages[1].text(), "Il y a une table.");

    let sent = &fake.streamed_requests()[1]["messages"];
    assert_eq!(sent[2]["tool_calls"][0]["function"]["name"], "ListTables");
    assert_eq!(sent[3]["role"], "tool");
    assert_eq!(sent[3]["content"], r#"["orders: 4 columns, has PK, 0 FKs"]"#);

    // The next turn reads the call again in the history, before the answer that followed it.
    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(chat("Merci"))
        .await
        .assert_ok();

    let sent = &fake.streamed_requests()[2]["messages"];
    let roles: Vec<&str> = sent
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|message| message["role"].as_str())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool", "assistant", "user"]);
    assert_eq!(sent[3]["tool_call_id"], sent[2]["tool_calls"][0]["id"]);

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
            "create table items (id int primary key, label varchar(40), price numeric(8,2), added_on date, \
             added_at timestamp, active boolean, data jsonb, tags text[])",
            "insert into items values (1, 'Thé', 12.50, '2026-02-03', '2026-02-03 10:20:30', true, '{\"a\": 1}', '{a,b}'), \
             (2, 'Café', 3.00, '2025-12-31', '2025-12-31 23:59:59', false, '[]', '{}')",
        ],
        _ => [
            "create table items (id int primary key, label varchar(40), price decimal(8,2), added_on date, \
             added_at datetime, active boolean, data json, big bigint unsigned, created_at timestamp(6) null)",
            "insert into items values (1, 'Thé', 12.50, '2026-02-03', '2026-02-03 10:20:30', true, '{\"a\": 1}', \
             18446744073709551615, '2026-02-03 10:20:30.123456'), \
             (2, 'Café', 3.00, '2025-12-31', '2025-12-31 23:59:59', false, '[]', 0, null)",
        ],
    }
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn a_read_query_reads_the_types_of_every_engine(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_agent_{}", laravel::str::ulid().to_string().to_lowercase());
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
        let mut tools = toolbox(config).await?;

        let answer = tools
            .call(
                "ReadQuery",
                &json!({
                    "query": "SELECT * FROM items WHERE added_on >= :since AND price > :price ORDER BY id",
                    "bindings": { "since": "2026-01-01", "price": "5" },
                }),
            )
            .await;
        let rows: Value =
            serde_json::from_str(&answer).map_err(|_| laravel::Error::msg(format!("{driver:?}: {answer}")))?;
        let row = &rows[0];

        assert_eq!(rows.as_array().map(Vec::len), Some(1), "{driver:?}: {answer}");
        assert_eq!(row["id"], 1, "{driver:?}");
        assert_eq!(row["label"], "Thé", "{driver:?}");
        assert_eq!(row["added_on"], "2026-02-03", "{driver:?}");
        assert_eq!(row["price"], "12.50", "{driver:?}: {answer}");

        match driver {
            Driver::Pgsql => {
                assert_eq!(row["tags"], json!(["a", "b"]));
                assert_eq!(row["data"], json!({ "a": 1 }));
                assert_eq!(row["active"], true);
            }
            _ => {
                assert_eq!(row["added_at"], "2026-02-03 10:20:30", "{driver:?}");
                assert_eq!(row["created_at"], "2026-02-03 10:20:30.123456", "{driver:?}: {answer}");
                assert_eq!(row["big"], "18446744073709551615", "{driver:?}");
                assert_eq!(row["active"], 1, "{driver:?}");
                assert!(
                    row["data"].as_str().is_some_and(|data| data.contains("\"a\"")),
                    "{driver:?}: {answer}"
                );
            }
        }

        let plan = tools
            .call(
                "ReadQuery",
                &json!({ "query": "EXPLAIN SELECT * FROM items", "bindings": {} }),
            )
            .await;
        assert!(plan.starts_with("[{"), "{driver:?}: {plan}");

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

/// The number of orders left in the shop of the project.
async fn orders_left(config: &DriverConfig) -> laravel::Result<i64> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut shop = Database::open(&config.settings(), &tunnels, false).await?;
    let count = shop.count("orders").await?;

    shop.close().await;

    Ok(count)
}

/// A conversation of a new user on a shop, with the fake model calling WriteQuery to delete the order 3, then writing
/// its final text.
async fn deleting_conversation(
    script_text: &'static str,
) -> laravel::Result<(FakeModel, User, DriverConfig, Conversation)> {
    let fake = FakeModel::start(Script {
        tool_call: Some((
            "WriteQuery",
            r#"{"query":"DELETE FROM orders WHERE id = :id","bindings":{"id":3}}"#,
        )),
        text: vec![script_text],
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let config = shop_config(false).await?;
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: config.project_id,
        title: Some("Commandes".to_string()),
    })
    .await?;

    Ok((fake, user, config, conversation))
}

fn read_write_chat(messages: Value) -> Value {
    json!({
        "messages": messages,
        "trigger": "submit-message",
        "provider": "fake",
        "model": MODEL,
        "access_mode": "read-write",
    })
}

fn user_asks(text: &str) -> Value {
    json!({ "id": "page-message", "role": "user", "parts": [{ "type": "text", "text": text }] })
}

/// The answer of the agent sent back by the page, with what the user decided for the call.
fn decided(approved: bool) -> Value {
    json!({
        "id": "page-answer",
        "role": "assistant",
        "parts": [{
            "type": "tool-WriteQuery",
            "toolCallId": "call_1",
            "state": "approval-responded",
            "input": { "query": "DELETE FROM orders", "bindings": {} },
            "approval": { "id": "call_1", "approved": approved },
        }],
    })
}

#[laravel::test]
async fn a_deletion_waits_for_the_user_then_runs_once_approved(app: Application) -> laravel::Result<()> {
    let (fake, user, config, conversation) = deleting_conversation("La commande 3 est supprimée.").await?;
    let chat_url = format!("/conversations/{}/chat", conversation.id);

    app.post(&chat_url)
        .acting_as(&user)
        .json(read_write_chat(json!([user_asks("Supprime la commande 3")])))
        .await
        .assert_ok()
        .assert_see_in_order(&[
            r#""type":"tool-input-available""#,
            r#""type":"tool-approval-request""#,
            r#"ai.approvals.write_query.delete"#,
            r#""type":"finish""#,
        ])
        .assert_dont_see(r#""type":"tool-output-available""#);

    assert_eq!(orders_left(&config).await?, 3);

    let messages = conversation.messages().await?;
    let paused = &messages[1];
    let MessagePart::Tool(call) = &paused.parts[0] else {
        panic!("the answer holds the call: {:?}", paused.parts);
    };
    assert_eq!(paused.status, MessageStatus::Paused);
    assert_eq!(call.state, ToolState::ApprovalRequested);
    assert!(paused.replay.is_some());

    // The page counts the rows the deletion would remove, without removing them.
    app.get(format!(
        "/conversations/{}/tool-calls/call_1/artifact/write-preview",
        conversation.id
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json_path("data.affectedRows", 1);
    assert_eq!(orders_left(&config).await?, 3);

    // The query the page sends back is ignored: the server runs the call it kept.
    app.post(&chat_url)
        .acting_as(&user)
        .json(read_write_chat(json!([
            user_asks("Supprime la commande 3"),
            decided(true)
        ])))
        .await
        .assert_ok()
        .assert_see_in_order(&[
            r#""type":"tool-output-available""#,
            "1 row(s) affected",
            r#""delta":"La commande 3 est supprimée.""#,
            r#""type":"finish""#,
        ]);

    assert_eq!(orders_left(&config).await?, 2);

    let messages = conversation.messages().await?;
    assert_eq!(messages.len(), 2, "the answer goes on in the same message");
    assert_eq!(messages[1].status, MessageStatus::Completed);
    assert!(messages[1].replay.is_none());
    assert_eq!(messages[1].text(), "La commande 3 est supprimée.");

    let sent = &fake.streamed_requests()[1]["messages"];
    assert_eq!(sent[2]["tool_calls"][0]["function"]["name"], "WriteQuery");
    assert_eq!(sent[3]["role"], "tool");
    assert!(
        sent[3]["content"]
            .as_str()
            .is_some_and(|content| content.contains("1 row(s) affected"))
    );

    // The same decisions sent again find no answer waiting: the deletion never runs twice.
    app.post(&chat_url)
        .acting_as(&user)
        .json(read_write_chat(json!([
            user_asks("Supprime la commande 3"),
            decided(true)
        ])))
        .await
        .assert_status(409);

    Ok(())
}

#[laravel::test]
async fn a_rejected_call_does_not_run_and_the_agent_is_told_why(app: Application) -> laravel::Result<()> {
    let (fake, user, config, conversation) = deleting_conversation("Je n'ai rien supprimé.").await?;
    let chat_url = format!("/conversations/{}/chat", conversation.id);

    app.post(&chat_url)
        .acting_as(&user)
        .json(read_write_chat(json!([user_asks("Supprime la commande 3")])))
        .await
        .assert_ok();
    app.post(&chat_url)
        .acting_as(&user)
        .json(read_write_chat(json!([
            user_asks("Supprime la commande 3"),
            decided(false)
        ])))
        .await
        .assert_ok()
        .assert_see_in_order(&[r#""type":"tool-output-denied""#, r#""delta":"Je n'ai rien supprimé.""#]);

    assert_eq!(orders_left(&config).await?, 3);

    let messages = conversation.messages().await?;
    let MessagePart::Tool(call) = &messages[1].parts[0] else {
        panic!("the answer holds the call: {:?}", messages[1].parts);
    };
    assert_eq!(call.state, ToolState::OutputDenied);

    let sent = &fake.streamed_requests()[1]["messages"];
    assert!(
        sent[3]["content"]
            .as_str()
            .is_some_and(|content| content.contains("The user rejected this tool call"))
    );

    Ok(())
}

#[laravel::test]
async fn the_agent_writes_only_in_the_read_write_mode(_app: Application) -> laravel::Result<()> {
    let config = shop_config(false).await?;
    let mut reading = toolbox(config.clone()).await?;

    assert!(
        reading
            .call("WriteQuery", &json!({ "query": "DELETE FROM orders", "bindings": {} }))
            .await
            .contains("There is no `WriteQuery` tool")
    );
    reading.close().await;

    let mut writing = Toolbox::new(
        AccessMode::ReadWrite,
        Some(config.clone()),
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    );
    let insert = json!({
        "query": "INSERT INTO orders (customer_id, total) VALUES (:customer, :total)",
        "bindings": { "customer": 2, "total": 12.5 },
    });

    assert_eq!(
        writing.approval("WriteQuery", &insert).await,
        Some(json!({ "key": "ai.approvals.write_query.insert", "params": {} }).to_string())
    );
    assert_eq!(
        writing.call("WriteQuery", &insert).await,
        "Query run successfully: 1 row(s) affected."
    );
    assert!(
        writing
            .approval("WriteQuery", &json!({ "query": "DELETE FROM orders", "bindings": {} }))
            .await
            .is_some()
    );

    // A table made in the answer is seen by the next calls of the same answer.
    assert_eq!(
        writing.call("ListTables", &json!({})).await.matches("columns").count(),
        2
    );
    assert_eq!(
        writing
            .call(
                "WriteQuery",
                &json!({ "query": "CREATE TABLE tags (id integer primary key)", "bindings": {} })
            )
            .await,
        "Query run successfully."
    );
    assert!(
        writing
            .call("FocusTable", &json!({ "tableName": "tags" }))
            .await
            .contains(r#""name":"tags""#)
    );
    assert!(
        writing
            .call("WriteQuery", &json!({ "query": "BEGIN", "bindings": {} }))
            .await
            .contains("transactions")
    );
    writing.close().await;

    assert_eq!(orders_left(&config).await?, 4);

    Ok(())
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn the_rows_a_write_would_change_are_counted_only_when_they_can_be_rolled_back(
    _app: Application,
) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let schemas = laravel::resolve::<Schemas>().await?;
    let name = format!("opendb_impact_{}", laravel::str::ulid().to_string().to_lowercase());
    let settings = server(Driver::Mysql, &name);

    app::cloning::connection::create_database(&settings, &tunnels).await?;

    let mut database = Database::open(&settings, &tunnels, false).await?;
    for statement in [
        "create table kept (id int primary key) engine = InnoDB",
        "create table plain (id int primary key) engine = MyISAM",
        "create table watched (id int primary key) engine = InnoDB",
        "create table log (id int) engine = MyISAM",
        "create trigger watched_deleted after delete on watched for each row insert into log values (old.id)",
        "insert into kept values (1), (2), (3)",
        "insert into plain values (1), (2)",
        "insert into watched values (1)",
    ] {
        database.execute(statement).await?;
    }

    let config = create!(DriverConfig::factory() {
        driver_id: Driver::Mysql,
        host: settings.host.clone(),
        port: settings.port.clone(),
        username: settings.username.clone(),
        password: settings.password.clone(),
        database: name.clone(),
    })
    .await?;
    let mut browser = app::tables::Browser::open(&config, &tunnels, &schemas, true).await?;
    let mut affected = async |sql: &str| {
        app::ai::artifacts::write_impact::affected_rows(&mut browser, &json!({ "query": sql, "bindings": {} }), &[])
            .await
            .map_err(|error| laravel::Error::msg(error.english()))
    };

    assert_eq!(affected("DELETE FROM kept WHERE id > 1").await?, Some(2));
    assert_eq!(affected("UPDATE kept SET id = id + 10").await?, Some(3));
    assert_eq!(affected("DELETE FROM plain").await?, None);
    assert_eq!(affected("DELETE FROM watched").await?, None);
    assert_eq!(affected("INSERT INTO kept VALUES (9)").await?, None);

    browser.close().await;

    assert_eq!(database.count("kept").await?, 3);
    assert_eq!(database.count("plain").await?, 2);
    assert_eq!(database.count("log").await?, 0);

    database.execute(&format!("drop database {name}")).await?;
    database.close().await;

    Ok(())
}

/// A conversation of a new user on a shop, with the fake model calling CreateRecord on the given table, then writing its
/// final text.
async fn creating_conversation(table: &'static str) -> laravel::Result<(FakeModel, User, DriverConfig, Conversation)> {
    let arguments: &'static str = match table {
        "customers" => r#"{"table":"customers","known_values":{"name":"Grace"}}"#,
        _ => r#"{"table":"orders"}"#,
    };
    let fake = FakeModel::start(Script {
        tool_call: Some(("CreateRecord", arguments)),
        text: vec!["Le client est créé."],
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let config = shop_config(false).await?;
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: config.project_id,
        title: Some("Clients".to_string()),
    })
    .await?;

    Ok((fake, user, config, conversation))
}

#[laravel::test]
async fn a_record_is_written_with_the_values_the_user_submits_in_its_form(app: Application) -> laravel::Result<()> {
    let (fake, user, config, conversation) = creating_conversation("customers").await?;
    let chat_url = format!("/conversations/{}/chat", conversation.id);
    let form_url = format!("/conversations/{}/tool-calls/call_1/record", conversation.id);

    app.post(&chat_url)
        .acting_as(&user)
        .json(read_write_chat(json!([user_asks("Ajoute la cliente Grace")])))
        .await
        .assert_ok()
        .assert_see_in_order(&[r#""type":"tool-approval-request""#, "ai.approvals.form_input"]);

    // The numbered key has no field: the database fills it.
    let form = app.get(&form_url).acting_as(&user).await.assert_ok().json();
    let fields = &form["data"]["fields"];
    assert_eq!(form["data"]["table"], "customers");
    assert_eq!(fields.as_array().map(Vec::len), Some(2), "{fields}");
    assert_eq!(fields[0]["name"], "email");
    assert_eq!(fields[0]["type"], "string");
    assert_eq!(fields[0]["required"], true);
    assert_eq!(fields[0]["unique"], true);
    assert_eq!(fields[0]["max_length"], 80);
    assert_eq!(fields[1]["name"], "name");
    assert_eq!(fields[1]["type"], "text");
    assert_eq!(fields[1]["required"], false);

    app.post(&form_url)
        .acting_as(&user)
        .json(json!({ "email": "  ", "name": "Grace" }))
        .await
        .assert_status(422)
        .assert_json_path("errors.email.0", "validation.required");
    app.post(&form_url)
        .acting_as(&user)
        .json(json!({ "email": "ada@example.com", "name": "Grace" }))
        .await
        .assert_status(422)
        .assert_json_path("errors.email.0", "validation.unique");
    app.post(&form_url)
        .acting_as(&user)
        .json(json!({ "email": "grace@example.com", "name": "Grace" }))
        .await
        .assert_ok();

    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut shop = Database::open(&config.settings(), &tunnels, false).await?;
    assert_eq!(
        shop.count("customers").await?,
        2,
        "nothing is written before the approval"
    );
    shop.close().await;

    app.post(&chat_url)
        .acting_as(&user)
        .json(read_write_chat(json!([
            user_asks("Ajoute la cliente Grace"),
            decided(true)
        ])))
        .await
        .assert_ok()
        .assert_see_in_order(&[
            r#""type":"tool-output-available""#,
            "Record created in `customers`",
            r#""delta":"Le client est créé.""#,
        ]);

    let sent = &fake.streamed_requests()[1]["messages"];
    let created = sent[3]["content"].as_str().unwrap_or_default();
    assert!(
        created.contains(r#""id":3"#) && created.contains(r#""email":"grace@example.com""#),
        "{created}"
    );

    let mut shop = Database::open(&config.settings(), &tunnels, false).await?;
    assert_eq!(shop.count("customers").await?, 3);
    shop.close().await;

    // The call no longer waits: its form is gone.
    app.get(&form_url).acting_as(&user).await.assert_status(404);

    Ok(())
}

#[laravel::test]
async fn a_record_is_written_only_with_values_submitted_for_a_table_the_agent_may_see(
    app: Application,
) -> laravel::Result<()> {
    let (_fake, user, config, conversation) = creating_conversation("orders").await?;
    let form_url = format!("/conversations/{}/tool-calls/call_1/record", conversation.id);

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(read_write_chat(json!([user_asks("Ajoute une commande")])))
        .await
        .assert_ok();

    // A customer that doesn't exist is refused, as a total that is no number.
    app.post(&form_url)
        .acting_as(&user)
        .json(json!({ "customer_id": "9", "total": "beaucoup" }))
        .await
        .assert_status(422)
        .assert_json_path("errors.total.0", "validation.numeric");
    app.post(&form_url)
        .acting_as(&user)
        .json(json!({ "customer_id": "9", "total": "12.5" }))
        .await
        .assert_status(422)
        .assert_json_path("errors.customer_id.0", "validation.exists");

    // Another user never reaches the form.
    let stranger = User::factory().root().create().await?;
    app.get(&form_url).acting_as(&stranger).await.assert_status(404);

    let mut writing = Toolbox::new(
        AccessMode::ReadWrite,
        Some(config.clone()),
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    )
    .in_conversation(conversation.id);

    assert!(
        writing
            .approval("CreateRecord", &json!({ "table": "orders" }))
            .await
            .is_some()
    );
    // A table that doesn't exist runs at once, and tells the agent so: no form that can't load.
    assert_eq!(
        writing.approval("CreateRecord", &json!({ "table": "invoices" })).await,
        None
    );
    assert!(
        writing
            .call_with_id("call_1", "CreateRecord", &json!({ "table": "invoices" }))
            .await
            .contains("invoices")
    );
    // Approved without values submitted, the call writes nothing.
    assert!(
        writing
            .call_with_id("call_2", "CreateRecord", &json!({ "table": "orders" }))
            .await
            .contains("No form data was submitted")
    );
    writing.close().await;

    assert_eq!(orders_left(&config).await?, 3);

    let hidden = shop_config(true).await?;
    let mut hiding = Toolbox::new(
        AccessMode::ReadWrite,
        Some(hidden),
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    );
    assert_eq!(
        hiding.approval("CreateRecord", &json!({ "table": "customers" })).await,
        None
    );
    assert!(
        hiding
            .call("CreateRecord", &json!({ "table": "customers" }))
            .await
            .contains("customers")
    );
    hiding.close().await;

    Ok(())
}

#[laravel::test]
async fn bytes_typed_in_hexadecimal_are_written_in_sqlite(_app: Application) -> laravel::Result<()> {
    let config = shop_config(false).await?;
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut shop = Database::open(&config.settings(), &tunnels, false).await?;
    shop.execute("create table files (id integer primary key, content blob not null unique)")
        .await?;
    shop.close().await;

    let schemas = laravel::resolve::<Schemas>().await?;
    let mut browser = Browser::open(&config, &tunnels, &schemas, true).await?;
    let form = RecordForm::of(browser.table("files")?);
    let content = json!({ "content": "0x0A0B" });

    assert_eq!(serde_json::to_value(&form.fields)?[0]["type"], "binary");

    let values = match form
        .validate(&mut browser.database, content.as_object().expect("an object"))
        .await
    {
        Ok(values) => values,
        Err(error) => panic!("{error:?}"),
    };
    let row = form.insert(&mut browser.database, &values).await?;

    assert_eq!(row["content"], "0x0A0B");
    match form
        .validate(&mut browser.database, content.as_object().expect("an object"))
        .await
    {
        Err(RecordError::Invalid(errors)) => {
            assert_eq!(errors, [("content".to_owned(), "validation.unique".to_owned())])
        }
        other => panic!("{other:?}"),
    }
    match form
        .validate(
            &mut browser.database,
            json!({ "content": "0xABC" }).as_object().expect("an object"),
        )
        .await
    {
        Err(RecordError::Invalid(errors)) => {
            assert_eq!(
                errors,
                [("content".to_owned(), "tables.records.errors.binary".to_owned())]
            )
        }
        other => panic!("{other:?}"),
    }

    browser.close().await;

    Ok(())
}

/// A table of each engine whose columns take values of every kind of field, with defaults and a numbered key.
fn tickets_statements(driver: Driver) -> Vec<&'static str> {
    match driver {
        Driver::Pgsql => vec![
            "create type mood as enum ('calm', 'busy')",
            "create table tickets (id serial primary key, code varchar(10) not null unique, \
             mood mood not null default 'calm', price numeric(8,2), opened_on date, \
             opened_at timestamp not null default now(), done boolean not null default false, data jsonb, \
             token bytea unique, flags bit(4))",
        ],
        _ => vec![
            "create table tickets (id int auto_increment primary key, code varchar(10) not null unique, \
             mood enum('calm', 'busy') not null default 'calm', price decimal(8,2), opened_on date, \
             opened_at datetime not null default current_timestamp, done boolean not null default false, data json, \
             token varbinary(16) unique, shape point, flags bit(4))",
        ],
    }
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn a_record_is_written_in_every_engine(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let schemas = laravel::resolve::<Schemas>().await?;

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_record_{}", laravel::str::ulid().to_string().to_lowercase());
        let settings = server(driver, &name);

        app::cloning::connection::create_database(&settings, &tunnels).await?;

        let mut database = Database::open(&settings, &tunnels, false).await?;
        for statement in tickets_statements(driver) {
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
        let mut browser = Browser::open(&config, &tunnels, &schemas, true).await?;
        let form = RecordForm::of(browser.table("tickets")?);
        let names: Vec<&str> = form.fields.iter().map(|field| field.name.as_str()).collect();

        let mut expected = vec![
            "code",
            "mood",
            "price",
            "opened_on",
            "opened_at",
            "done",
            "data",
            "token",
        ];
        if driver == Driver::Pgsql {
            expected.push("flags");
        } else {
            expected.extend(["shape", "flags"]);
        }

        assert_eq!(names, expected, "{driver:?}");
        assert_eq!(
            form.fields[1].options,
            Some(vec!["calm".to_owned(), "busy".to_owned()]),
            "{driver:?}"
        );
        assert!(form.fields[0].required && form.fields[0].unique, "{driver:?}");
        assert!(!form.fields[1].required && !form.fields[4].required, "{driver:?}");

        let values = match form
            .validate(
                &mut browser.database,
                json!({
                    "code": "A1",
                    "mood": "busy",
                    "price": "12.50",
                    "opened_on": "2026-12-08",
                    "done": true,
                    "data": "{\"a\": 1}",
                    "token": "0x0A0B",
                    "shape": "POINT(1 2)",
                    "flags": "0101",
                })
                .as_object()
                .expect("an object"),
            )
            .await
        {
            Ok(values) => values,
            Err(error) => panic!("{driver:?}: {error:?}"),
        };
        let row = form.insert(&mut browser.database, &values).await?;

        assert_eq!(row["id"], 1, "{driver:?}: {row:?}");
        assert_eq!(row["code"], "A1", "{driver:?}");
        assert_eq!(row["mood"], "busy", "{driver:?}");
        assert_eq!(row["opened_on"], "2026-12-08", "{driver:?}");
        assert!(!row["opened_at"].is_null(), "{driver:?}: the default applies");
        assert!(row["done"] == true || row["done"] == 1, "{driver:?}: {row:?}");
        assert!(
            row["token"] == "0x0A0B" || row["token"] == "\\x0a0b",
            "{driver:?}: {row:?}"
        );

        if driver == Driver::Pgsql {
            assert_eq!(row["flags"], "0101", "{driver:?}");
        } else {
            assert_eq!(row["flags"], "0x05", "{driver:?}");

            let query =
                BoundQuery::new("select ST_AsText(shape) as shape from tickets", None).map_err(laravel::Error::msg)?;
            let read = statement::read_only(&mut browser.database, &query, 1)
                .await
                .map_err(laravel::Error::msg)?;

            assert_eq!(read.rows[0]["shape"], "POINT(1 2)", "{driver:?}");
        }

        match form
            .validate(
                &mut browser.database,
                json!({ "code": "A1", "mood": "lost" }).as_object().expect("an object"),
            )
            .await
        {
            Err(RecordError::Invalid(errors)) => {
                assert_eq!(errors, [("mood".to_owned(), "validation.in".to_owned()),], "{driver:?}")
            }
            other => panic!("{driver:?}: {other:?}"),
        }
        match form
            .validate(
                &mut browser.database,
                json!({ "code": "A1", "token": "0a0b" }).as_object().expect("an object"),
            )
            .await
        {
            Err(RecordError::Invalid(errors)) => {
                assert_eq!(
                    errors,
                    [
                        ("code".to_owned(), "validation.unique".to_owned()),
                        ("token".to_owned(), "validation.unique".to_owned())
                    ],
                    "{driver:?}"
                )
            }
            other => panic!("{driver:?}: {other:?}"),
        }

        browser.close().await;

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
