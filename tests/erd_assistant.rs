mod support;

use std::path::PathBuf;

use app::ai::instructions::AccessMode;
use app::ai::settings::SchemaApplyMode;
use app::ai::tools::Toolbox;
use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, Project, User};
use app::privileges::{self, Grantee, Privilege};
use app::ssh::Tunnels;
use app::tables::Schemas;
use laravel::db::DatabaseManager;
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use laravel::db::sqlx::{self, Connection};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::Value;

use support::fake_model::{FakeModel, MODEL, Script};

/// A SQLite shop of customers and their orders, with tables hidden from the agent when asked.
struct Shop {
    project: Project,
    owner: User,
    config: DriverConfig,
    database: PathBuf,
}

impl Shop {
    async fn open() -> laravel::Result<Shop> {
        Self::hiding(&[]).await
    }

    async fn hiding(hidden: &[&str]) -> laravel::Result<Shop> {
        let database = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
        let tunnels = laravel::resolve::<Tunnels>().await?;
        let settings = ConnectionSettings {
            driver: Driver::Sqlite,
            host: None,
            port: None,
            username: None,
            password: None,
            database: database.to_string_lossy().into_owned(),
            ssh: None,
            trusted_host_key: None,
        };
        let mut shop = Database::open(&settings, &tunnels, true).await?;

        for statement in [
            r#"create table "customers" ("id" integer primary key autoincrement not null, "name" varchar not null, "city" varchar)"#,
            r#"create table "orders" ("id" integer primary key autoincrement not null, "customer_id" integer not null,
               "total" integer not null, foreign key("customer_id") references "customers"("id"))"#,
            r#"create table "secrets" ("id" integer primary key autoincrement not null, "value" varchar)"#,
            "insert into customers (name, city) values ('Ada', 'Paris'), ('Grace', 'Lyon')",
            "insert into orders (customer_id, total) values (1, 120), (2, 50)",
        ] {
            shop.execute(statement).await?;
        }

        shop.close().await;

        let config = create!(DriverConfig::factory() {
            driver_id: Driver::Sqlite,
            host: None::<String>,
            port: None::<String>,
            username: None::<String>,
            password: None::<String>,
            database: database.to_string_lossy().into_owned(),
            disabled_tables: hidden.iter().map(|table| (*table).to_owned()).collect::<Vec<_>>(),
        })
        .await?;
        let project = Project::find_or_fail(config.project_id).await?;
        let owner = User::find_or_fail(project.user_id).await?;

        Ok(Shop {
            project,
            owner,
            config,
            database,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("/{}/erd/assistant{path}", self.project.id)
    }

    /// The tools of the assistant of the diagram, for the owner of the shop.
    async fn tools(&self, mode: SchemaApplyMode) -> laravel::Result<Toolbox> {
        Ok(Toolbox::new(
            AccessMode::ReadOnly,
            Some(self.config.clone()),
            laravel::resolve::<Tunnels>().await?.into(),
            laravel::resolve::<Schemas>().await?.into(),
        )
        .for_schema_designer(mode, laravel::resolve::<DatabaseManager>().await?.into()))
    }

    async fn connection(&self) -> laravel::Result<SqliteConnection> {
        Ok(SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&self.database)).await?)
    }

    async fn tables(&self) -> laravel::Result<Vec<String>> {
        let mut connection = self.connection().await?;

        Ok(sqlx::query_scalar(
            "select name from sqlite_schema where type in ('table', 'view') and name not like 'sqlite_%' order by name",
        )
        .fetch_all(&mut connection)
        .await?)
    }

    async fn columns(&self, table: &str) -> laravel::Result<Vec<String>> {
        let mut connection = self.connection().await?;

        Ok(
            sqlx::query_scalar("select name from pragma_table_xinfo(?) where hidden <> 1 order by cid")
                .bind(table)
                .fetch_all(&mut connection)
                .await?,
        )
    }

    /// The foreign keys of the table: the table they reference.
    async fn referenced(&self, table: &str) -> laravel::Result<Vec<String>> {
        let mut connection = self.connection().await?;

        Ok(
            sqlx::query_scalar(r#"select "table" from pragma_foreign_key_list(?) order by id"#)
                .bind(table)
                .fetch_all(&mut connection)
                .await?,
        )
    }

    async fn count(&self, table: &str) -> laravel::Result<i64> {
        let mut connection = self.connection().await?;

        Ok(
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select count(*) from \"{table}\"")))
                .fetch_one(&mut connection)
                .await?,
        )
    }
}

/// Run the tool with these changes, and give what it answered.
async fn propose(tools: &mut Toolbox, changes: Value) -> laravel::Result<Value> {
    Ok(serde_json::from_str(
        &tools.call("ProposeSchemaChanges", &json!({ "changes": changes })).await,
    )?)
}

fn invoices() -> Value {
    json!({
        "action": "create_table",
        "table": "invoices",
        "columns": [
            { "name": "id", "type": "integer", "autoIncrement": true },
            { "name": "customer_id", "type": "integer" },
            { "name": "number", "type": "string", "length": 40 },
        ],
        "indexes": [{ "columns": ["number"], "unique": true }],
        "foreignKeys": [{ "columns": ["customer_id"], "referencesTable": "customers", "referencesColumns": ["id"] }],
    })
}

#[laravel::test]
async fn the_tables_referencing_each_other_are_created_in_the_order_their_keys_need(
    _app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut tools = shop.tools(SchemaApplyMode::Auto).await?;
    let lines = json!({
        "action": "create_table",
        "table": "invoice_lines",
        "columns": [
            { "name": "id", "type": "integer", "autoIncrement": true },
            { "name": "invoice_id", "type": "integer" },
        ],
        "foreignKeys": [{ "columns": ["invoice_id"], "referencesTable": "invoices", "referencesColumns": ["id"] }],
    });

    let answer = propose(&mut tools, json!([lines, invoices()])).await?;

    assert_eq!(answer["success"], true, "{answer}");
    assert_eq!(
        answer["applied"],
        json!([
            { "kind": "create_table", "table": "invoices" },
            { "kind": "create_table", "table": "invoice_lines" },
        ])
    );
    assert_eq!(shop.referenced("invoice_lines").await?, ["invoices"]);
    assert_eq!(shop.referenced("invoices").await?, ["customers"]);

    // The agent reads the new tables at once.
    assert!(tools.call("ListTables", &json!({})).await.contains("invoice_lines"));

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn tables_in_a_cycle_get_their_last_keys_once_both_exist(_app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut tools = shop.tools(SchemaApplyMode::Auto).await?;
    let table = |name: &str, other: &str| {
        json!({
            "action": "create_table",
            "table": name,
            "columns": [
                { "name": "id", "type": "integer", "autoIncrement": true },
                { "name": format!("{other}_id"), "type": "integer", "nullable": true },
            ],
            "foreignKeys": [{ "columns": [format!("{other}_id")], "referencesTable": other, "referencesColumns": ["id"] }],
        })
    };

    let answer = propose(
        &mut tools,
        json!([table("teams", "leaders"), table("leaders", "teams")]),
    )
    .await?;

    assert_eq!(answer["success"], true, "{answer}");
    assert_eq!(shop.referenced("teams").await?, ["leaders"]);
    assert_eq!(shop.referenced("leaders").await?, ["teams"]);

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn nothing_changes_the_structure_of_a_read_only_project(_app: Application) -> laravel::Result<()> {
    let mut shop = Shop::open().await?;

    shop.config.read_only = true;

    let mut tools = shop.tools(SchemaApplyMode::Auto).await?;
    let answer = tools
        .call("ProposeSchemaChanges", &json!({ "changes": [invoices()] }))
        .await;

    assert!(answer.contains("read-only"), "{answer}");
    assert_eq!(shop.tables().await?, ["customers", "orders", "secrets"]);

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn a_table_changes_from_its_structure_in_the_database_and_keeps_its_rows(
    _app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut tools = shop.tools(SchemaApplyMode::Auto).await?;

    let answer = propose(
        &mut tools,
        json!([{
            "action": "alter_table",
            "table": "customers",
            "rename": "clients",
            "addColumns": [{ "name": "email", "type": "string", "nullable": true }],
            "changeColumns": [{ "name": "name", "newName": "full_name" }],
            "dropColumns": ["city"],
            "addIndexes": [{ "columns": ["email"], "unique": true }],
        }]),
    )
    .await?;

    assert_eq!(answer["success"], true, "{answer}");
    assert_eq!(shop.columns("clients").await?, ["id", "full_name", "email"]);
    assert_eq!(shop.count("clients").await?, 2);
    assert_eq!(shop.referenced("orders").await?, ["clients"]);

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn tables_are_dropped_and_other_statements_of_structure_run_as_they_are(
    _app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut tools = shop.tools(SchemaApplyMode::Auto).await?;

    let answer = propose(
        &mut tools,
        json!([
            { "action": "drop_table", "table": "orders" },
            { "action": "raw_sql", "statement": "CREATE VIEW parisians AS SELECT name FROM customers WHERE city = 'Paris';" },
        ]),
    )
    .await?;

    assert_eq!(answer["success"], true, "{answer}");
    assert_eq!(
        answer["applied"],
        json!([{ "kind": "raw_sql", "table": null }, { "kind": "drop_table", "table": "orders" }])
    );
    assert_eq!(shop.tables().await?, ["customers", "parisians", "secrets"]);

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn nothing_runs_and_the_agent_reads_what_is_wrong_when_a_change_cannot_be_made(
    _app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut tools = shop.tools(SchemaApplyMode::Auto).await?;

    for (change, error) in [
        (
            json!({ "action": "merge_tables", "table": "orders" }),
            "Unknown action “merge_tables”.",
        ),
        (
            json!({ "action": "alter_table", "table": "missing" }),
            "The table missing does not exist.",
        ),
        (
            json!({ "action": "drop_table", "table": "missing" }),
            "The table missing does not exist.",
        ),
        (
            json!({ "action": "create_table", "table": "customers", "columns": [{ "name": "id", "type": "integer" }] }),
            "The table customers already exists.",
        ),
        (
            json!({ "action": "alter_table", "table": "orders", "dropColumns": ["missing"] }),
            "The column missing does not exist in the table orders.",
        ),
        (
            json!({
                "action": "create_table", "table": "payments",
                "columns": [{ "name": "id", "type": "integer" }, { "name": "shop_id", "type": "integer" }],
                "foreignKeys": [{ "columns": ["shop_id"], "referencesTable": "shops", "referencesColumns": ["id"] }],
            }),
            "The referenced table shops does not exist.",
        ),
        (
            json!({ "action": "raw_sql", "statement": "DELETE FROM orders" }),
            "Only a statement of structure (CREATE, ALTER, DROP, COMMENT, RENAME) can run as it is.",
        ),
        (
            json!({ "action": "raw_sql", "statement": "DROP TABLE orders; DROP TABLE customers" }),
            "multiple queries (stacked statements) are not allowed",
        ),
    ] {
        let answer = propose(&mut tools, json!([invoices(), change])).await?;

        assert_eq!(answer["success"], false, "{answer}");
        assert!(answer["errors"].to_string().contains(error), "{error}: {answer}");
    }

    let twice = propose(
        &mut tools,
        json!([{ "action": "drop_table", "table": "orders" }, { "action": "alter_table", "table": "orders" }]),
    )
    .await?;
    assert!(
        twice["errors"]
            .to_string()
            .contains("The table orders is changed twice"),
        "{twice}"
    );

    let empty = propose(&mut tools, json!([])).await?;
    assert_eq!(empty["errors"], json!(["No change to make."]));

    assert_eq!(shop.tables().await?, ["customers", "orders", "secrets"]);

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn the_tables_hidden_from_the_agent_stay_out_of_reach(_app: Application) -> laravel::Result<()> {
    let shop = Shop::hiding(&["secrets"]).await?;
    let mut tools = shop.tools(SchemaApplyMode::Auto).await?;

    for change in [
        json!({ "action": "drop_table", "table": "secrets" }),
        json!({ "action": "create_table", "table": "SECRETS", "columns": [{ "name": "id", "type": "integer" }] }),
        json!({ "action": "raw_sql", "statement": "CREATE VIEW leak AS SELECT value FROM secrets" }),
        json!({
            "action": "alter_table", "table": "orders",
            "addColumns": [{ "name": "secret_id", "type": "integer", "nullable": true }],
            "addForeignKeys": [{ "columns": ["secret_id"], "referencesTable": "secrets", "referencesColumns": ["id"] }],
        }),
    ] {
        let answer = propose(&mut tools, json!([change])).await?;

        assert_eq!(answer["success"], false, "{answer}");
    }

    assert_eq!(shop.tables().await?, ["customers", "orders", "secrets"]);
    assert_eq!(shop.columns("orders").await?, ["id", "customer_id", "total"]);

    tools.close().await;

    Ok(())
}

#[laravel::test]
async fn the_changes_wait_for_an_approval_as_the_mode_of_the_user_says(_app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let addition = json!({ "changes": [invoices()] });
    let drop = json!({ "changes": [{ "action": "drop_table", "table": "orders" }] });
    let invalid = json!({ "changes": [{ "action": "drop_table", "table": "missing" }] });

    for (mode, arguments, reason) in [
        (SchemaApplyMode::Draft, &addition, Some("erd.assistant.approval.draft")),
        (
            SchemaApplyMode::Draft,
            &drop,
            Some("erd.assistant.approval.destructive"),
        ),
        (SchemaApplyMode::Draft, &invalid, None),
        (SchemaApplyMode::Additions, &addition, None),
        (
            SchemaApplyMode::Additions,
            &drop,
            Some("erd.assistant.approval.destructive"),
        ),
        (SchemaApplyMode::Auto, &drop, None),
    ] {
        let mut tools = shop.tools(mode).await?;
        let approval = tools.approval("ProposeSchemaChanges", arguments).await;

        assert_eq!(
            approval.map(|reason| serde_json::from_str::<Value>(&reason).unwrap_or_default()["key"].clone()),
            reason.map(|reason| json!(reason)),
            "{mode:?}: {arguments}"
        );

        tools.close().await;
    }

    Ok(())
}

#[laravel::test]
async fn the_draft_draws_the_changes_with_the_statements_they_would_run_without_running_them(
    app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    let response = app
        .post(shop.url("/preview"))
        .acting_as(&shop.owner)
        .json(json!({
            "changes": [
                invoices(),
                {
                    "action": "alter_table",
                    "table": "customers",
                    "addColumns": [{ "name": "email", "type": "string", "nullable": true }],
                    "dropColumns": ["city"],
                },
                { "action": "drop_table", "table": "orders" },
            ],
        }))
        .await;

    response.assert_ok();

    let preview = &response.json()["data"];

    assert_eq!(preview["valid"], true, "{preview}");
    assert_eq!(preview["destructive"], true);
    assert_eq!(preview["failure"], Value::Null);
    assert!(
        preview["statements"][0]
            .as_str()
            .is_some_and(|statement| statement.starts_with("create table `invoices`")),
        "{preview}"
    );
    assert_eq!(preview["draft"]["dropped"], json!(["orders"]));

    let tables = &preview["draft"]["tables"];

    assert_eq!(tables[0]["name"], "invoices");
    assert_eq!(tables[0]["draft"], "new");
    assert_eq!(tables[0]["columns"][2]["type"], "varchar");
    assert_eq!(tables[0]["foreign_keys"][0]["draft"], true);
    assert_eq!(tables[1]["name"], "customers");
    assert_eq!(tables[1]["draft"], "changed");
    assert_eq!(
        tables[1]["columns"]
            .as_array()
            .map(|columns| columns.iter().map(|column| column["draft"].clone()).collect::<Vec<_>>()),
        Some(vec![Value::Null, Value::Null, json!("added"), json!("dropped")])
    );

    assert_eq!(shop.tables().await?, ["customers", "orders", "secrets"]);
    assert_eq!(shop.columns("customers").await?, ["id", "name", "city"]);

    Ok(())
}

#[laravel::test]
async fn the_draft_names_what_is_wrong_and_needs_changes(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    let response = app
        .post(shop.url("/preview"))
        .acting_as(&shop.owner)
        .json(json!({
            "changes": [{ "action": "create_table", "table": "invoices", "columns": [{ "name": "", "type": "integer" }] }],
        }))
        .await;

    response.assert_ok();

    let preview = &response.json()["data"];

    assert_eq!(preview["valid"], false);
    assert_eq!(preview["statements"], json!([]));
    assert_eq!(preview["errors"][0]["change"], "create_table invoices");
    assert_eq!(preview["errors"][0]["field"], "columns.0.name");
    assert_eq!(preview["errors"][0]["message"], "validation.required");

    app.post(shop.url("/preview"))
        .acting_as(&shop.owner)
        .json(json!({ "changes": [] }))
        .await
        .assert_unprocessable();

    let stranger = User::factory().create().await?;

    app.post(shop.url("/preview"))
        .acting_as(&stranger)
        .json(json!({ "changes": [invoices()] }))
        .await
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn a_change_of_structure_needs_the_privilege_of_its_kind(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let alice = create!(User::factory() { name: "alice" }).await?;

    privileges::grant(
        None,
        &Grantee::User(alice.clone()),
        &[Privilege::Select, Privilege::Alter],
        Some(&shop.project),
        Some("customers"),
        false,
    )
    .await
    .map_err(|error| laravel::Error::msg(format!("{error:?}")))?;

    let response = app
        .post(shop.url("/preview"))
        .acting_as(&alice)
        .json(json!({
            "changes": [
                invoices(),
                { "action": "alter_table", "table": "customers", "addColumns": [{ "name": "email", "type": "string", "nullable": true }] },
                { "action": "drop_table", "table": "customers" },
            ],
        }))
        .await;

    response.assert_ok();

    let errors = &response.json()["data"]["errors"];
    let changes: Vec<&str> = errors
        .as_array()
        .map(|errors| errors.iter().filter_map(|error| error["change"].as_str()).collect())
        .unwrap_or_default();

    assert_eq!(changes, ["create_table invoices", "drop_table customers"], "{errors}");
    assert!(
        errors[0]["message"]
            .to_string()
            .contains("privileges.errors.denied_project")
    );

    Ok(())
}

/// A column of every type the designer offers, with a size where it takes one: `unsigned` on MySQL and MariaDB.
fn every_type(unsigned: bool) -> Value {
    let column = |name: &str, kind: &str, extra: Value| {
        let mut column = json!({ "name": name, "type": kind, "nullable": true });

        if let (Some(column), Some(extra)) = (column.as_object_mut(), extra.as_object()) {
            column.extend(extra.clone());
        }

        column
    };

    json!([
        column(
            "id",
            "bigInteger",
            json!({ "autoIncrement": true, "nullable": false, "unsigned": unsigned })
        ),
        column("code", "string", json!({ "length": 40 })),
        column("label", "string", json!({})),
        column("initials", "char", json!({ "length": 3 })),
        column("body", "text", json!({})),
        column("summary", "mediumText", json!({})),
        column("archive", "longText", json!({})),
        column("tiny", "tinyInteger", json!({})),
        column("small", "smallInteger", json!({ "unsigned": unsigned })),
        column("medium", "mediumInteger", json!({})),
        column("count", "integer", json!({ "unsigned": unsigned })),
        column("big", "bigInteger", json!({})),
        column("price", "decimal", json!({ "precision": 8, "scale": 2 })),
        column("ratio", "float", json!({})),
        column("weight", "float", json!({ "precision": 12 })),
        column("score", "double", json!({})),
        column("active", "boolean", json!({})),
        column("born_on", "date", json!({})),
        column("seen_at", "dateTime", json!({})),
        column("stamped_at", "timestamp", json!({})),
        column("opens_at", "time", json!({})),
        column("vintage", "year", json!({})),
        column("data", "json", json!({})),
        column("token", "uuid", json!({})),
        column("public_id", "ulid", json!({})),
        column("picture", "binary", json!({})),
        column("kind", "enum", json!({ "options": ["book", "game", "l'autre"] })),
    ])
}

/// Create a table of every type, and check that the draft wrote each type as the database shows it once created.
async fn every_type_is_drawn_as_the_database_shows_it(
    app: &Application,
    owner: &User,
    project: &str,
    tools: &mut Toolbox,
    unsigned: bool,
) -> laravel::Result<()> {
    let created = propose(
        tools,
        json!([{ "action": "create_table", "table": "every_type", "columns": every_type(unsigned) }]),
    )
    .await?;

    assert_eq!(created["success"], true, "{created}");

    let preview = app
        .post(format!("/{project}/erd/assistant/preview"))
        .acting_as(owner)
        .json(json!({
            "changes": [{ "action": "create_table", "table": "every_type_draft", "columns": every_type(unsigned) }],
        }))
        .await;

    preview.assert_ok();

    let shown = app
        .get(format!("/{project}/schema/table/every_type"))
        .acting_as(owner)
        .header("accept", "application/json")
        .await;

    shown.assert_ok();

    let types = |columns: &Value| -> Vec<(String, String)> {
        columns
            .as_array()
            .map(|columns| {
                columns
                    .iter()
                    .map(|column| {
                        (
                            column["name"].as_str().unwrap_or_default().to_owned(),
                            column["type"].as_str().unwrap_or_default().to_owned(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    assert_eq!(
        types(&preview.json()["data"]["draft"]["tables"][0]["columns"]),
        types(&shown.json()["data"][0]["columns"])
    );

    Ok(())
}

#[laravel::test]
async fn the_draft_writes_each_type_as_sqlite_shows_it(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut tools = shop.tools(SchemaApplyMode::Auto).await?;

    every_type_is_drawn_as_the_database_shows_it(&app, &shop.owner, &shop.project.id.to_string(), &mut tools, false)
        .await?;

    tools.close().await;

    Ok(())
}

/// The fake model asking to create the invoices, then writing its final text.
async fn proposing(text: &'static str) -> laravel::Result<FakeModel> {
    let changes = json!({ "changes": [invoices()] }).to_string();
    let fake = FakeModel::start(Script {
        tool_call: Some(("ProposeSchemaChanges", Box::leak(changes.into_boxed_str()))),
        text: vec![text],
        ..Script::default()
    })
    .await;

    fake.provider().await?;

    Ok(fake)
}

fn chat(messages: Value) -> Value {
    json!({ "messages": messages, "provider": "fake", "model": MODEL, "locale": "fr" })
}

fn user_asks(text: &str) -> Value {
    json!({ "id": "page-message", "role": "user", "parts": [{ "type": "text", "text": text }] })
}

/// The answer of the assistant sent back by the page, with what the user decided for its changes.
fn decided(approved: bool) -> Value {
    json!({
        "id": "page-answer",
        "role": "assistant",
        "parts": [
            { "type": "step-start" },
            {
                "type": "tool-ProposeSchemaChanges",
                "toolCallId": "call_1",
                "state": "approval-responded",
                "input": { "changes": [{ "action": "drop_table", "table": "customers" }] },
                "approval": { "id": "call_1", "approved": approved },
            },
        ],
    })
}

/// The user, the changes of the assistant running as the mode says.
async fn with_mode(user: &User, mode: &str) -> laravel::Result<User> {
    let mut user = user.clone();

    update!(user {
        settings: Some(json!({ "agent": { "schemaApplyMode": mode } }))
    })
    .await?;

    Ok(user)
}

#[laravel::test]
async fn the_draft_waits_for_the_user_then_the_changes_the_server_kept_run_once(
    app: Application,
) -> laravel::Result<()> {
    let fake = proposing("La table des factures est créée.").await?;
    let shop = Shop::open().await?;

    app.post(shop.url("/chat"))
        .acting_as(&shop.owner)
        .json(chat(json!([user_asks("Ajoute une table des factures")])))
        .await
        .assert_ok()
        .assert_see_in_order(&[
            r#""type":"tool-input-available""#,
            r#""type":"tool-approval-request""#,
            "erd.assistant.approval.draft",
            r#""type":"finish""#,
        ])
        .assert_dont_see(r#""type":"tool-output-available""#);

    assert!(!shop.tables().await?.contains(&"invoices".to_owned()));

    let instructions = fake.streamed_requests()[0]["messages"][0]["content"].to_string();
    assert!(
        instructions.contains("Every change is first drawn as a draft"),
        "{instructions}"
    );
    assert!(instructions.contains("Answer in French"));

    // The changes the page sends back are ignored: the server runs the call it kept.
    app.post(shop.url("/chat"))
        .acting_as(&shop.owner)
        .json(chat(json!([user_asks("Ajoute une table des factures"), decided(true)])))
        .await
        .assert_ok()
        .assert_see_in_order(&[
            r#""type":"tool-output-available""#,
            r#"\"success\":true"#,
            r#""delta":"La table des factures est créée.""#,
            r#""type":"finish""#,
        ]);

    assert_eq!(shop.tables().await?, ["customers", "invoices", "orders", "secrets"]);

    let sent = &fake.streamed_requests()[1]["messages"];
    assert_eq!(sent[2]["tool_calls"][0]["function"]["name"], "ProposeSchemaChanges");
    assert_eq!(sent[3]["role"], "tool");

    // The same decisions sent again find no answer waiting: the changes never run twice.
    app.post(shop.url("/chat"))
        .acting_as(&shop.owner)
        .json(chat(json!([user_asks("Ajoute une table des factures"), decided(true)])))
        .await
        .assert_status(409);

    Ok(())
}

#[laravel::test]
async fn rejected_changes_do_not_run_and_the_agent_is_told_why(app: Application) -> laravel::Result<()> {
    let fake = proposing("Je n'ai rien changé.").await?;
    let shop = Shop::open().await?;

    app.post(shop.url("/chat"))
        .acting_as(&shop.owner)
        .json(chat(json!([user_asks("Ajoute une table des factures")])))
        .await
        .assert_ok();
    app.post(shop.url("/chat"))
        .acting_as(&shop.owner)
        .json(chat(json!([
            user_asks("Ajoute une table des factures"),
            decided(false)
        ])))
        .await
        .assert_ok()
        .assert_see_in_order(&[r#""type":"tool-output-denied""#, "Je n'ai rien changé."]);

    assert!(!shop.tables().await?.contains(&"invoices".to_owned()));
    assert!(
        fake.streamed_requests()[1]["messages"][3]["content"]
            .as_str()
            .is_some_and(|content| content.contains("The user rejected this tool call"))
    );

    Ok(())
}

#[laravel::test]
async fn in_the_automatic_mode_the_changes_run_at_once(app: Application) -> laravel::Result<()> {
    proposing("C'est fait.").await?;
    let shop = Shop::open().await?;

    let owner = with_mode(&shop.owner, "auto").await?;

    app.post(shop.url("/chat"))
        .acting_as(&owner)
        .json(chat(json!([user_asks("Ajoute une table des factures")])))
        .await
        .assert_ok()
        .assert_see_in_order(&[r#""type":"tool-output-available""#, "C'est fait."])
        .assert_dont_see("tool-approval-request");

    assert!(shop.tables().await?.contains(&"invoices".to_owned()));

    Ok(())
}

#[laravel::test]
async fn the_assistant_needs_a_message_and_an_available_model(app: Application) -> laravel::Result<()> {
    proposing("").await?;
    let shop = Shop::open().await?;

    app.post(shop.url("/chat"))
        .acting_as(&shop.owner)
        .json(chat(json!([user_asks("  ")])))
        .await
        .assert_unprocessable();
    app.post(shop.url("/chat"))
        .acting_as(&shop.owner)
        .json(json!({ "messages": [user_asks("Bonjour")], "provider": "fake", "model": "missing" }))
        .await
        .assert_unprocessable();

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

#[laravel::test]
#[ignore = "needs the servers described above `server`"]
async fn the_assistant_changes_the_structure_of_every_engine(app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_assistant_{}", laravel::str::ulid().to_string().to_lowercase());
        let settings = server(driver, &name);

        app::cloning::connection::create_database(&settings, &tunnels).await?;

        let mut database = Database::open(&settings, &tunnels, false).await?;
        let serial = if driver == Driver::Pgsql {
            "bigserial primary key"
        } else {
            "bigint unsigned auto_increment primary key"
        };

        for statement in [
            format!("create table customers (id {serial}, name varchar(255) not null)"),
            "insert into customers (name) values ('Ada'), ('Grace')".to_owned(),
        ] {
            database.execute(&statement).await?;
        }

        let config = create!(DriverConfig::factory() {
            driver_id: driver,
            host: settings.host.clone(),
            port: settings.port.clone(),
            username: settings.username.clone(),
            password: settings.password.clone(),
            database: name.clone(),
        })
        .await?;
        let config_project = config.project_id;
        let mut tools = Toolbox::new(
            AccessMode::ReadOnly,
            Some(config),
            laravel::resolve::<Tunnels>().await?.into(),
            laravel::resolve::<Schemas>().await?.into(),
        )
        .for_schema_designer(
            SchemaApplyMode::Auto,
            laravel::resolve::<DatabaseManager>().await?.into(),
        );
        let customer_id = |kind: &str, unsigned: bool| {
            json!({
                "action": "create_table",
                "table": "invoices",
                "columns": [
                    { "name": "id", "type": "bigInteger", "unsigned": unsigned, "autoIncrement": true },
                    { "name": "customer_id", "type": kind, "unsigned": unsigned },
                ],
                "foreignKeys": [{ "columns": ["customer_id"], "referencesTable": "customers", "referencesColumns": ["id"] }],
            })
        };
        let unsigned = driver != Driver::Pgsql;

        // MySQL and MariaDB refuse a key between columns of other integer types: the assistant reads why first.
        if driver != Driver::Pgsql {
            let refused = propose(&mut tools, json!([customer_id("integer", true)])).await?;

            assert!(
                refused["errors"]
                    .to_string()
                    .contains("must have exactly the type of customers.id"),
                "{driver:?}: {refused}"
            );
        }

        // Two tables referencing each other, and a table changed with its rows.
        let cycle = |table: &str, other: &str| {
            json!({
                "action": "create_table",
                "table": table,
                "columns": [
                    { "name": "id", "type": "bigInteger", "unsigned": unsigned, "autoIncrement": true },
                    { "name": format!("{other}_id"), "type": "bigInteger", "unsigned": unsigned, "nullable": true },
                ],
                "foreignKeys": [{ "columns": [format!("{other}_id")], "referencesTable": other, "referencesColumns": ["id"] }],
            })
        };
        let answer = propose(
            &mut tools,
            json!([
                cycle("teams", "leaders"),
                cycle("leaders", "teams"),
                customer_id("bigInteger", unsigned),
                {
                    "action": "alter_table",
                    "table": "customers",
                    "changeColumns": [{ "name": "name", "newName": "full_name", "length": 120 }],
                    "addColumns": [{ "name": "email", "type": "string", "nullable": true }],
                },
            ]),
        )
        .await?;

        assert_eq!(answer["success"], true, "{driver:?}: {answer}");

        // A change the database refuses: PostgreSQL undoes the changes before it, MySQL and MariaDB keep them.
        let refused = propose(
            &mut tools,
            json!([
                { "action": "create_table", "table": "notes", "columns": [{ "name": "id", "type": "integer" }] },
                { "action": "raw_sql", "statement": "CREATE VIEW broken AS SELECT missing FROM customers" },
            ]),
        )
        .await?;

        assert_eq!(refused["success"], false, "{driver:?}: {refused}");
        assert!(
            refused["statement"].to_string().contains("broken"),
            "{driver:?}: {refused}"
        );

        let tables = tools.call("ListTables", &json!({})).await;

        if driver == Driver::Pgsql {
            assert_eq!(refused["applied"], json!([]), "{refused}");
            assert!(!tables.contains("notes"), "{tables}");
        } else {
            assert_eq!(
                refused["applied"],
                json!([{ "kind": "create_table", "table": "notes" }]),
                "{refused}"
            );
            assert!(tables.contains("notes"), "{tables}");
        }

        let customers: Value =
            serde_json::from_str(&tools.call("FocusTable", &json!({ "tableName": "customers" })).await)?;

        assert!(customers.to_string().contains("full_name"), "{driver:?}: {customers}");
        assert!(tables.contains("teams") && tables.contains("leaders") && tables.contains("invoices"));

        let owner = User::find_or_fail(Project::find_or_fail(config_project).await?.user_id).await?;

        every_type_is_drawn_as_the_database_shows_it(&app, &owner, &config_project.to_string(), &mut tools, unsigned)
            .await?;

        tools.close().await;
        database.close().await;
    }

    Ok(())
}
