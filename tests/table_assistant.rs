mod support;

use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, Project, Provider, User};
use app::ssh::Tunnels;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::Value;

use support::fake_model::{FakeModel, MODEL, Script};

/// A SQLite shop of customers and their orders, with a table hidden from the agent.
struct Shop {
    project: Project,
    owner: User,
}

impl Shop {
    async fn open() -> laravel::Result<Shop> {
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
            r#"create table "customers" ("id" integer primary key autoincrement not null, "name" varchar not null)"#,
            r#"create table "orders" ("id" integer primary key autoincrement not null, "customer_id" integer not null,
               "total" integer not null, "note" varchar, foreign key("customer_id") references "customers"("id"))"#,
            r#"create table "secrets" ("id" integer primary key autoincrement not null, "value" varchar)"#,
            "insert into customers (name) values ('Ada'), ('Grace')",
            "insert into orders (customer_id, total, note) values (1, 120, 'gift'), (2, 50, null)",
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
            disabled_tables: vec!["secrets".to_owned()],
        })
        .await?;
        let project = Project::find_or_fail(config.project_id).await?;
        let owner = User::find_or_fail(project.user_id).await?;

        Ok(Shop { project, owner })
    }

    fn url(&self, table: &str, path: &str) -> String {
        format!("/{}/tables/{table}/{path}", self.project.id)
    }
}

/// The fake model giving this answer to a helper, in place of the one answering before.
async fn answering(answer: Value) -> laravel::Result<FakeModel> {
    let fake = FakeModel::start(Script {
        tool_calls: vec![("Answer", answer.to_string())],
        ..Script::default()
    })
    .await;

    match Provider::query().find("fake".to_string()).await? {
        Some(mut provider) => {
            update!(provider {
                api_url: Some(fake.url.clone())
            })
            .await?;
        }
        None => {
            fake.provider().await?;
        }
    }

    Ok(fake)
}

fn model(data: Value) -> Value {
    let mut request = json!({ "provider": "fake", "model": MODEL, "locale": "fr" });

    if let (Some(request), Some(data)) = (request.as_object_mut(), data.as_object()) {
        request.extend(data.clone());
    }

    request
}

#[laravel::test]
async fn the_helpers_refuse_a_table_hidden_from_the_agent(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = answering(json!({ "match": "all", "conditions": [], "explanation": "" })).await?;
    let profile = app.get(shop.url("orders", "profile")).acting_as(&shop.owner).await;

    profile.assert_ok();
    assert_eq!(profile.json()["data"]["table"], "orders");
    assert_eq!(profile.json()["data"]["totalRows"], 2);

    app.get(shop.url("secrets", "profile"))
        .acting_as(&shop.owner)
        .await
        .assert_forbidden();

    for helper in ["ai/filter", "ai/insights", "ai/indexes"] {
        app.post(shop.url("secrets", helper))
            .acting_as(&shop.owner)
            .json(model(json!({ "prompt": "everything" })))
            .await
            .assert_forbidden();
    }

    assert!(fake.requests().is_empty());

    let stranger = User::factory().create().await?;

    app.get(shop.url("orders", "profile"))
        .acting_as(&stranger)
        .await
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn a_filter_written_by_the_agent_is_checked_against_the_table(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = answering(json!({
        "match": "all",
        "conditions": [
            { "column": "total", "operator": ">", "value": "100" },
            { "column": "note", "operator": "is_not_null", "value": "" },
        ],
        "explanation": "Les commandes de plus de 100 avec une note.",
    }))
    .await?;

    let response = app
        .post(shop.url("orders", "ai/filter"))
        .acting_as(&shop.owner)
        .json(model(json!({ "prompt": "commandes de plus de 100 avec une note" })))
        .await;

    response.assert_ok();
    assert_eq!(
        response.json()["data"],
        json!({
            "match": "all",
            "filters": [
                { "column": "total", "operator": ">", "value": "100" },
                { "column": "note", "operator": "is_not_null", "value": null },
            ],
            "explanation": "Les commandes de plus de 100 avec une note.",
        })
    );

    let instructions = fake.requests()[0]["messages"][0]["content"].to_string();
    assert!(instructions.contains("- total : integer"), "{instructions}");
    assert!(instructions.contains("in French"));
    assert!(!instructions.contains("secrets"));

    answering(json!({
        "match": "all",
        "conditions": [{ "column": "price", "operator": "=", "value": "1" }],
        "explanation": "",
    }))
    .await?;

    app.post(shop.url("orders", "ai/filter"))
        .acting_as(&shop.owner)
        .json(model(json!({ "prompt": "le prix vaut 1" })))
        .await
        .assert_unprocessable()
        .assert_see("tables.errors.unknown_column");

    Ok(())
}

#[laravel::test]
async fn the_indexes_are_suggested_from_the_plan_of_the_view(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = answering(json!({
        "indexes": [{
            "statement": "CREATE INDEX orders_total_index ON orders (total)",
            "columns": ["total"],
            "reason": "Évite de lire toute la table.",
            "impact": "medium",
        }],
        "note": "La table est lue en entier.",
    }))
    .await?;

    let response = app
        .post(format!(
            "{}?filters[0][column]=total&filters[0][operator]=%3E&filters[0][value]=100",
            shop.url("orders", "ai/indexes")
        ))
        .acting_as(&shop.owner)
        .json(model(json!({})))
        .await;

    response.assert_ok();

    let data = &response.json()["data"];
    assert_eq!(data["indexes"][0]["columns"], json!(["total"]));
    assert_eq!(data["note"], "La table est lue en entier.");

    let query = data["query"].as_str().unwrap_or_default();
    assert!(query.contains(r#"from "orders" where "total" > "#), "{query}");

    let context: Value = serde_json::from_str(fake.requests()[0]["messages"][1]["content"].as_str().unwrap_or("{}"))?;
    assert_eq!(context["query"], query);
    assert_eq!(context["estimatedRows"], 2);
    assert!(
        context["steps"].as_array().is_some_and(|steps| !steps.is_empty()),
        "{context}"
    );

    Ok(())
}

#[laravel::test]
async fn the_quick_chat_answers_about_the_rows_of_the_view(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = FakeModel::start(Script {
        text: vec!["Une seule commande dépasse 100."],
        ..Script::default()
    })
    .await;

    fake.provider().await?;

    app.post(format!(
        "{}?filters[0][column]=total&filters[0][operator]=%3E&filters[0][value]=100",
        shop.url("orders", "ai/chat")
    ))
    .acting_as(&shop.owner)
    .json(model(json!({
        "messages": [{ "id": "page-message", "role": "user", "parts": [{ "type": "text", "text": "Combien ?" }] }],
    })))
    .await
    .assert_ok()
    .assert_see_in_order(&["Une seule commande dépasse 100.", r#""type":"finish""#]);

    let request = &fake.streamed_requests()[0];
    let instructions = request["messages"][0]["content"].to_string();
    assert!(instructions.contains(r#"where \"total\" > "#), "{instructions}");
    assert!(instructions.contains("Answer in French"));

    let tools: Vec<&str> = request["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert_eq!(tools.len(), 4, "{tools:?}");
    assert!(tools.contains(&"ReadQuery"));

    app.post(shop.url("orders", "ai/chat"))
        .acting_as(&shop.owner)
        .json(model(json!({ "messages": [] })))
        .await
        .assert_unprocessable();

    Ok(())
}
