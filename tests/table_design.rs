mod support;

use std::path::PathBuf;

use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, Project, User};
use app::privileges::{self, Grantee, Privilege};
use app::ssh::Tunnels;
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use laravel::db::sqlx::{self, Connection, Row};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

use support::fake_model::{FakeModel, MODEL, Script};

/// The shop of the tests of opendb, as Laravel writes it on SQLite: three customers, and their three orders.
struct Shop {
    project: Project,
    owner: User,
    database: PathBuf,
}

impl Shop {
    async fn open() -> laravel::Result<Shop> {
        Self::hiding(&[]).await
    }

    /// The shop, with tables hidden from the agent.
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
               "total" integer not null, "status" varchar not null,
               foreign key("customer_id") references "customers"("id"))"#,
            "insert into customers (name, city) values ('Ada', 'Paris'), ('Grace', 'Lyon'), ('Alan', null)",
            "insert into orders (customer_id, total, status) values (1, 120, 'paid'), (1, 80, 'pending'), (2, 50, 'paid')",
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
            database,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("/{}/tables{path}", self.project.id)
    }

    /// The database of the shop, read by the test itself.
    async fn connection(&self) -> laravel::Result<SqliteConnection> {
        Ok(SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&self.database)).await?)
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

    async fn has_table(&self, table: &str) -> laravel::Result<bool> {
        let mut connection = self.connection().await?;
        let count: i64 = sqlx::query_scalar("select count(*) from sqlite_schema where type = 'table' and name = ?")
            .bind(table)
            .fetch_one(&mut connection)
            .await?;

        Ok(count == 1)
    }

    async fn strings(&self, query: &'static str) -> laravel::Result<Vec<Option<String>>> {
        let mut connection = self.connection().await?;

        Ok(sqlx::query(query)
            .fetch_all(&mut connection)
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect())
    }

    async fn number(&self, query: &'static str) -> laravel::Result<i64> {
        let mut connection = self.connection().await?;

        Ok(sqlx::query_scalar(query).fetch_one(&mut connection).await?)
    }

    /// The foreign keys of the table: their column, the table and column they reference, and what a deletion does.
    async fn foreign_keys(&self, table: &str) -> laravel::Result<Vec<(String, String, String, String)>> {
        let mut connection = self.connection().await?;

        Ok(
            sqlx::query_as(r#"select "from", "table", "to", on_delete from pragma_foreign_key_list(?) order by id"#)
                .bind(table)
                .fetch_all(&mut connection)
                .await?,
        )
    }

    async fn design(&self, app: &Application, table: &str) -> Value {
        let response = app
            .get(self.url(&format!("/{table}/design")))
            .acting_as(&self.owner)
            .header("accept", "application/json")
            .await;

        response.assert_ok();

        response.json()["data"].clone()
    }
}

/// A new column of the designer, with what the test changes.
fn column(name: &str, kind: &str, overrides: Value) -> Value {
    let mut column = json!({
        "original": null, "changed": false, "name": name, "type": kind, "length": null, "precision": null,
        "scale": null, "unsigned": false, "nullable": false, "defaultKind": "none", "default": null,
        "autoIncrement": false, "options": [],
    });

    if let (Some(column), Some(overrides)) = (column.as_object_mut(), overrides.as_object()) {
        column.extend(overrides.clone());
    }

    column
}

#[laravel::test]
async fn a_table_is_created_with_its_columns_keys_and_indexes(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let design = json!({
        "name": "products",
        "columns": [
            column("id", "bigInteger", json!({ "autoIncrement": true, "unsigned": true })),
            column("customer_id", "bigInteger", json!({ "unsigned": true, "nullable": true })),
            column("sku", "string", json!({ "length": 32 })),
            column("price", "decimal", json!({ "precision": 8, "scale": 2, "defaultKind": "value", "default": "0" })),
            column("kind", "enum", json!({ "options": ["book", "game"] })),
        ],
        "primaryKey": ["id"],
        "indexes": [{ "original": null, "name": null, "columns": ["sku"], "unique": true }],
        "foreignKeys": [{
            "original": null, "name": null, "columns": ["customer_id"], "referencesTable": "customers",
            "referencesColumns": ["id"], "onDelete": "set null", "onUpdate": null,
        }],
    });

    app.post(shop.url("/preview"))
        .acting_as(&shop.owner)
        .json(design.clone())
        .await
        .assert_ok()
        .assert_json_path_where("data.statements.0", |sql: String| {
            sql.starts_with("create table `products`")
        });
    assert!(!shop.has_table("products").await?, "the preview creates nothing");

    app.post(shop.url(""))
        .acting_as(&shop.owner)
        .json(design)
        .await
        .assert_ok();

    let mut connection = shop.connection().await?;

    sqlx::query("insert into products (customer_id, sku, kind) values (1, 'A-1', 'book')")
        .execute(&mut connection)
        .await?;
    let (id, price): (i64, i64) = sqlx::query_as("select id, price from products")
        .fetch_one(&mut connection)
        .await?;
    assert_eq!((id, price), (1, 0));
    assert!(
        sqlx::query("insert into products (sku, kind) values ('A-1', 'game')")
            .execute(&mut connection)
            .await
            .is_err(),
        "the sku is unique"
    );
    assert!(
        sqlx::query("insert into products (sku, kind) values ('B-2', 'film')")
            .execute(&mut connection)
            .await
            .is_err(),
        "the kind is one of its options"
    );

    let read = shop.design(&app, "products").await;

    assert_eq!(read["primaryKey"], json!(["id"]));
    assert_eq!(read["columns"][2]["type"], "string");
    assert_eq!(read["foreignKeys"][0]["referencesTable"], "customers");
    assert_eq!(read["foreignKeys"][0]["onDelete"], "set null");

    Ok(())
}

#[laravel::test]
async fn a_table_changes_its_columns_and_keeps_its_rows(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut design = shop.design(&app, "customers").await;
    let mut renamed = design["columns"][1].clone();

    renamed["name"] = json!("full_name");
    renamed["changed"] = json!(true);
    renamed["length"] = json!(120);
    design["columns"] = json!([
        design["columns"][0],
        renamed,
        column("email", "string", json!({ "nullable": true }))
    ]);
    design["indexes"] =
        json!([{ "original": null, "name": "customers_email_unique", "columns": ["email"], "unique": true }]);

    app.post(shop.url("/customers/design/preview"))
        .acting_as(&shop.owner)
        .json(design.clone())
        .await
        .assert_ok();
    assert_eq!(shop.columns("customers").await?, ["id", "name", "city"]);

    app.put(shop.url("/customers/design"))
        .acting_as(&shop.owner)
        .json(design)
        .await
        .assert_ok();

    assert_eq!(shop.columns("customers").await?, ["id", "full_name", "email"]);
    assert_eq!(
        shop.strings("select full_name from customers order by id").await?,
        [Some("Ada".into()), Some("Grace".into()), Some("Alan".into())]
    );
    assert_eq!(shop.number("select count(*) from orders").await?, 3);
    assert_eq!(shop.foreign_keys("orders").await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn a_foreign_key_is_added_to_a_table_that_keeps_its_rows(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut connection = shop.connection().await?;

    sqlx::query(
        r#"create table "reviews" ("id" integer primary key autoincrement not null, "customer_id" integer not null, "body" text not null)"#,
    )
    .execute(&mut connection)
    .await?;
    sqlx::query("insert into reviews (customer_id, body) values (2, 'Parfait')")
        .execute(&mut connection)
        .await?;
    connection.close().await?;

    let mut design = shop.design(&app, "reviews").await;

    design["foreignKeys"] = json!([{
        "original": null, "name": null, "columns": ["customer_id"], "referencesTable": "customers",
        "referencesColumns": ["id"], "onDelete": "cascade", "onUpdate": null,
    }]);

    app.put(shop.url("/reviews/design"))
        .acting_as(&shop.owner)
        .json(design)
        .await
        .assert_ok();

    assert_eq!(
        shop.foreign_keys("reviews").await?,
        [(
            "customer_id".to_owned(),
            "customers".to_owned(),
            "id".to_owned(),
            "CASCADE".to_owned()
        )]
    );
    assert_eq!(
        shop.strings("select body from reviews").await?,
        [Some("Parfait".into())]
    );

    Ok(())
}

#[laravel::test]
async fn the_statement_the_database_refuses_is_reported(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut design = shop.design(&app, "orders").await;

    // Ada has two orders: the index cannot be unique.
    design["indexes"]
        .as_array_mut()
        .expect("the indexes")
        .push(json!({ "original": null, "name": null, "columns": ["customer_id"], "unique": true }));

    let response = app
        .put(shop.url("/orders/design"))
        .acting_as(&shop.owner)
        .json(design)
        .await;

    response.assert_invalid(&["design"]);
    assert!(
        response.json()["statement"]
            .as_str()
            .is_some_and(|statement| statement.starts_with("create unique index")),
        "{}",
        response.json()
    );
    assert_eq!(shop.columns("orders").await?, ["id", "customer_id", "total", "status"]);

    Ok(())
}

#[laravel::test]
async fn a_design_with_two_columns_of_the_same_name_or_a_name_to_quote_is_refused(
    app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    app.post(shop.url(""))
        .acting_as(&shop.owner)
        .json(json!({
            "name": "bad name",
            "columns": [column("a", "integer", json!({})), column("A", "integer", json!({}))],
            "primaryKey": [],
            "indexes": [],
            "foreignKeys": [],
        }))
        .await
        .assert_invalid(&["name", "columns.1.name"]);

    Ok(())
}

#[laravel::test]
async fn a_table_is_copied_renamed_emptied_and_dropped(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    app.post(shop.url("/customers/duplicate"))
        .acting_as(&shop.owner)
        .json(json!({ "name": "clients", "withRows": true }))
        .await
        .assert_ok();
    assert_eq!(shop.number("select count(*) from clients").await?, 3);

    app.post(shop.url("/clients/rename"))
        .acting_as(&shop.owner)
        .json(json!({ "name": "people" }))
        .await
        .assert_ok();
    assert!(shop.has_table("people").await?);
    assert!(!shop.has_table("clients").await?);

    app.post(shop.url("/people/truncate"))
        .acting_as(&shop.owner)
        .json(json!({}))
        .await
        .assert_ok()
        .assert_json_path("data.deleted", 3);
    assert_eq!(shop.number("select count(*) from people").await?, 0);

    app.delete(shop.url("/people"))
        .acting_as(&shop.owner)
        .json(json!({}))
        .await
        .assert_ok();
    assert!(!shop.has_table("people").await?);

    app.post(shop.url("/customers/rename"))
        .acting_as(&shop.owner)
        .json(json!({ "name": "bad name" }))
        .await
        .assert_invalid(&["name"]);

    Ok(())
}

#[laravel::test]
async fn a_column_of_a_sqlite_table_moves_with_its_rows_constraints_indexes_triggers_views_and_counter(
    app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut connection = shop.connection().await?;

    for statement in [
        r#"create table "notes" (
            "id" integer primary key autoincrement not null,
            "title, with comma" varchar not null default 'a, (b)', -- a comment, with a comma
            body text check (length(body) > 0) collate nocase,
            [score] integer default (1 + 2),
            words integer generated always as (length(body)) virtual,
            constraint notes_title_unique unique ("title, with comma")
        )"#,
        "create index notes_score_index on notes (score)",
        "create view long_notes as select id, body from notes where words > 3",
        "create trigger notes_score_trigger after insert on notes begin update notes set score = score + 1 where id = new.id; end",
        r#"insert into notes ("title, with comma", body) values ('One', 'first'), ('Two', 'hi'), ('Three', 'last')"#,
        "delete from notes where id = 3",
    ] {
        sqlx::query(statement).execute(&mut connection).await?;
    }
    connection.close().await?;

    let movement = json!({ "column": "score", "after": "id" });

    app.post(shop.url("/notes/columns/move/preview"))
        .acting_as(&shop.owner)
        .json(movement.clone())
        .await
        .assert_ok()
        .assert_json_path_where("data.statements.1", |sql: String| {
            sql.starts_with(r#"create table "__temp__notes""#)
        });
    assert_eq!(
        shop.columns("notes").await?,
        ["id", "title, with comma", "body", "score", "words"]
    );

    app.post(shop.url("/notes/columns/move"))
        .acting_as(&shop.owner)
        .json(movement)
        .await
        .assert_ok();

    assert_eq!(
        shop.columns("notes").await?,
        ["id", "score", "title, with comma", "body", "words"]
    );

    let mut connection = shop.connection().await?;
    let rows: Vec<(i64, i64, String, i64)> = sqlx::query_as("select id, score, body, words from notes order by id")
        .fetch_all(&mut connection)
        .await?;

    assert_eq!(rows, [(1, 4, "first".into(), 5), (2, 4, "hi".into(), 2)]);
    assert_eq!(shop.number("select count(*) from long_notes").await?, 1);

    let definition: String = sqlx::query_scalar("select sql from sqlite_schema where name = 'notes'")
        .fetch_one(&mut connection)
        .await?;

    assert!(
        definition.contains("check (length(body) > 0) collate nocase"),
        "{definition}"
    );
    assert!(definition.contains("a comment, with a comma"), "{definition}");
    assert_eq!(
        shop.number("select count(*) from sqlite_schema where name in ('notes_score_index', 'notes_score_trigger')")
            .await?,
        2
    );
    assert!(
        sqlx::query(r#"insert into notes ("title, with comma", body) values ('One', 'again')"#)
            .execute(&mut connection)
            .await
            .is_err(),
        "the title stays unique"
    );
    assert!(
        sqlx::query(r#"insert into notes ("title, with comma", body) values ('Empty', '')"#)
            .execute(&mut connection)
            .await
            .is_err(),
        "the body keeps its check"
    );

    // The counter goes on after the deleted row, and the trigger still runs.
    sqlx::query(r#"insert into notes ("title, with comma", body) values ('Four', 'next')"#)
        .execute(&mut connection)
        .await?;
    let (id, score): (i64, i64) = sqlx::query_as("select id, score from notes where body = 'next'")
        .fetch_one(&mut connection)
        .await?;

    assert_eq!((id, score), (4, 4));

    Ok(())
}

#[laravel::test]
async fn a_column_moved_first_keeps_the_foreign_keys_from_and_to_its_table(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    app.post(shop.url("/orders/columns/move"))
        .acting_as(&shop.owner)
        .json(json!({ "column": "status", "after": null }))
        .await
        .assert_ok();
    app.post(shop.url("/customers/columns/move"))
        .acting_as(&shop.owner)
        .json(json!({ "column": "id", "after": "city" }))
        .await
        .assert_ok();

    assert_eq!(shop.columns("orders").await?, ["status", "id", "customer_id", "total"]);
    assert_eq!(shop.columns("customers").await?, ["name", "city", "id"]);
    assert_eq!(shop.foreign_keys("orders").await?[0].1, "customers");
    assert_eq!(shop.strings("pragma foreign_key_check").await?.len(), 0);
    assert_eq!(
        shop.number("select sum(total) from orders where customer_id = 1")
            .await?,
        200
    );

    Ok(())
}

#[laravel::test]
async fn a_column_already_in_place_runs_nothing_and_an_unknown_one_is_refused(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    app.post(shop.url("/customers/columns/move"))
        .acting_as(&shop.owner)
        .json(json!({ "column": "name", "after": "id" }))
        .await
        .assert_ok()
        .assert_json_path("data.statements", json!([]));

    app.post(shop.url("/customers/columns/move/preview"))
        .acting_as(&shop.owner)
        .json(json!({ "column": "email", "after": null }))
        .await
        .assert_invalid(&["design"]);

    app.post(shop.url("/customers/columns/move"))
        .acting_as(&shop.owner)
        .json(json!({ "after": "id" }))
        .await
        .assert_invalid(&["column"]);

    Ok(())
}

#[laravel::test]
async fn the_columns_take_the_order_of_the_design_new_ones_included(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let mut design = shop.design(&app, "customers").await;
    let (id, mut name, city) = (
        design["columns"][0].clone(),
        design["columns"][1].clone(),
        design["columns"][2].clone(),
    );

    name["name"] = json!("full_name");
    design["columns"] = json!([id, city, column("email", "string", json!({ "nullable": true })), name]);

    app.post(shop.url("/customers/design/preview"))
        .acting_as(&shop.owner)
        .json(design.clone())
        .await
        .assert_ok();
    assert_eq!(shop.columns("customers").await?, ["id", "name", "city"]);

    app.put(shop.url("/customers/design"))
        .acting_as(&shop.owner)
        .json(design)
        .await
        .assert_ok();

    assert_eq!(shop.columns("customers").await?, ["id", "city", "email", "full_name"]);
    assert_eq!(
        shop.strings("select city || ':' || full_name from customers order by id")
            .await?,
        [Some("Paris:Ada".into()), Some("Lyon:Grace".into()), None]
    );
    assert_eq!(shop.foreign_keys("orders").await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn a_change_of_structure_needs_the_privilege_of_its_kind(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let alice = create!(User::factory() { name: "alice" }).await?;

    privileges::grant(
        None,
        &Grantee::User(alice.clone()),
        &[Privilege::Select],
        Some(&shop.project),
        Some("customers"),
        false,
    )
    .await
    .map_err(|error| laravel::Error::msg(format!("{error:?}")))?;

    let design = shop.design(&app, "customers").await;

    app.get(shop.url("/customers/design"))
        .acting_as(&alice)
        .header("accept", "application/json")
        .await
        .assert_ok();
    app.put(shop.url("/customers/design"))
        .acting_as(&alice)
        .json(design)
        .await
        .assert_forbidden();
    app.delete(shop.url("/customers"))
        .acting_as(&alice)
        .json(json!({}))
        .await
        .assert_forbidden();
    app.post(shop.url(""))
        .acting_as(&alice)
        .json(json!({
            "name": "products",
            "columns": [column("id", "integer", json!({}))],
            "primaryKey": ["id"],
            "indexes": [],
            "foreignKeys": [],
        }))
        .await
        .assert_forbidden();

    assert!(shop.has_table("customers").await?);
    assert!(!shop.has_table("products").await?);

    Ok(())
}

/// The invoices the fake model proposes, with the fields the test changes.
fn proposed_invoices(overrides: Value) -> String {
    let mut proposal = json!({
        "table": "invoices",
        "columns": [
            { "name": "id", "type": "bigInteger", "unsigned": true, "autoIncrement": true },
            { "name": "customer_id", "type": "bigInteger", "unsigned": true },
            { "name": "number", "type": "string", "length": 40 },
            { "name": "issued_at", "type": "date", "nullable": true },
        ],
        "indexes": [{ "columns": ["number"], "unique": true }],
        "foreignKeys": [{
            "columns": ["customer_id"], "referencesTable": "customers", "referencesColumns": ["id"], "onDelete": "cascade",
        }],
    });

    if let (Some(proposal), Some(overrides)) = (proposal.as_object_mut(), overrides.as_object()) {
        proposal.extend(overrides.clone());
    }

    proposal.to_string()
}

async fn ask_designer(app: &Application, shop: &Shop, data: Value) -> TestResponse {
    let mut request = json!({
        "provider": "fake",
        "model": MODEL,
        "prompt": "Une table des factures de chaque client",
    });

    if let (Some(request), Some(data)) = (request.as_object_mut(), data.as_object()) {
        request.extend(data.clone());
    }

    app.post(shop.url("/ai/design"))
        .acting_as(&shop.owner)
        .json(request)
        .await
}

#[laravel::test]
async fn the_assistant_proposes_the_whole_table_without_creating_it(app: Application) -> laravel::Result<()> {
    let shop = Shop::hiding(&["orders"]).await?;
    let fake = FakeModel::start(Script {
        tool_calls: vec![("ProposeTableDesign", proposed_invoices(json!({})))],
        title: "Les factures, reliées à leur client.",
        ..Script::default()
    })
    .await;

    fake.provider().await?;

    let response = ask_designer(
        &app,
        &shop,
        json!({ "form": { "name": "invoices", "columns": [{ "name": "id", "type": "bigInteger" }] } }),
    )
    .await;

    response
        .assert_ok()
        .assert_json_path("data.explanation", "Les factures, reliées à leur client.")
        .assert_json_path("data.design.name", "invoices")
        .assert_json_path("data.design.primaryKey", json!(["id"]))
        .assert_json_path("data.design.columns.2.length", 40)
        .assert_json_path("data.design.columns.3.nullable", true)
        .assert_json_path("data.design.indexes.0.unique", true)
        .assert_json_path("data.design.foreignKeys.0.referencesTable", "customers")
        .assert_json_path("data.design.foreignKeys.0.onDelete", "cascade");

    let names: Vec<Value> = response.json()["data"]["design"]["columns"]
        .as_array()
        .expect("the columns")
        .iter()
        .map(|column| column["name"].clone())
        .collect();

    assert_eq!(
        names,
        [json!("id"), json!("customer_id"), json!("number"), json!("issued_at")]
    );
    assert!(!shop.has_table("invoices").await?);

    // The agent reads the request, the form, and only the tables it may see.
    let request = fake.requests()[0].to_string();

    assert!(request.contains("Une table des factures de chaque client"), "{request}");
    assert!(request.contains("customers"), "{request}");
    assert!(request.contains(r#"\"name\":\"invoices\""#), "{request}");
    assert!(!request.contains("orders"), "{request}");

    Ok(())
}

#[laravel::test]
async fn the_assistant_keeps_the_proposal_that_follows_the_rules(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = FakeModel::start(Script {
        tool_calls: vec![
            ("ProposeTableDesign", proposed_invoices(json!({}))),
            ("ProposeTableDesign", proposed_invoices(json!({ "table": "customers" }))),
        ],
        title: "Les factures.",
        ..Script::default()
    })
    .await;

    fake.provider().await?;

    ask_designer(&app, &shop, json!({}))
        .await
        .assert_ok()
        .assert_json_path("data.design.name", "invoices");

    // The agent learns why its second table was refused.
    let answers = fake.requests()[1].to_string();

    assert!(answers.contains(r#"\"success\":false"#), "{answers}");

    Ok(())
}

#[laravel::test]
async fn the_assistant_leaves_out_the_plain_indexes_already_covered(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = FakeModel::start(Script {
        tool_calls: vec![(
            "ProposeTableDesign",
            proposed_invoices(json!({ "indexes": [
                { "columns": ["customer_id", "number"], "unique": true },
                { "columns": ["customer_id"] },
                { "columns": ["id"] },
                { "columns": ["issued_at"] },
                { "columns": ["issued_at"] },
                { "columns": ["number", "issued_at"] },
            ] })),
        )],
        title: "Les factures.",
        ..Script::default()
    })
    .await;

    fake.provider().await?;

    let response = ask_designer(&app, &shop, json!({})).await;
    let indexes: Vec<(Value, Value)> = response.json()["data"]["design"]["indexes"]
        .as_array()
        .expect("the indexes")
        .iter()
        .map(|index| (index["columns"].clone(), index["unique"].clone()))
        .collect();

    assert_eq!(
        indexes,
        [
            (json!(["customer_id", "number"]), json!(true)),
            (json!(["issued_at"]), json!(false)),
            (json!(["number", "issued_at"]), json!(false)),
        ]
    );

    Ok(())
}

#[laravel::test]
async fn the_assistant_says_why_it_proposes_no_table(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = FakeModel::start(Script {
        title: "La table customers contient déjà les clients.",
        ..Script::default()
    })
    .await;

    fake.provider().await?;

    ask_designer(&app, &shop, json!({ "prompt": "Une table des clients" }))
        .await
        .assert_ok()
        .assert_json(
            json!({ "data": { "design": null, "explanation": "La table customers contient déjà les clients." } }),
        );

    Ok(())
}

#[laravel::test]
async fn the_assistant_without_a_valid_table_nor_a_reason_fails(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = FakeModel::start(Script {
        tool_calls: vec![(
            "ProposeTableDesign",
            proposed_invoices(json!({ "foreignKeys": [
                { "columns": ["customer_id"], "referencesTable": "suppliers", "referencesColumns": ["id"] },
            ] })),
        )],
        ..Script::default()
    })
    .await;

    fake.provider().await?;

    ask_designer(&app, &shop, json!({})).await.assert_invalid_messages(&[(
        "ai",
        &json!({ "key": "tables.designer.assistant.no_design" }).to_string(),
    )]);

    Ok(())
}

#[laravel::test]
async fn the_assistant_needs_a_sentence(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let fake = FakeModel::start(Script::default()).await;

    fake.provider().await?;

    ask_designer(&app, &shop, json!({ "prompt": "  " }))
        .await
        .assert_invalid(&["prompt"]);
    assert!(fake.requests().is_empty());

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

fn names(design: &Value, list: &str, field: &str) -> Vec<String> {
    design[list]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| match &item[field] {
                    Value::Array(columns) => columns.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","),
                    other => other.as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

#[laravel::test]
#[ignore = "needs the servers described above `server`"]
async fn the_designer_creates_changes_and_reorders_the_tables_of_every_engine(app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let owner = User::factory().root().create().await?;

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_design_{}", laravel::str::ulid().to_string().to_lowercase());
        let settings = server(driver, &name);

        app::cloning::connection::create_database(&settings, &tunnels).await?;

        let mut database = Database::open(&settings, &tunnels, false).await?;
        let serial = if driver == Driver::Pgsql {
            "bigserial primary key"
        } else {
            "bigint unsigned auto_increment primary key"
        };
        let reference = if driver == Driver::Pgsql {
            "bigint"
        } else {
            "bigint unsigned"
        };

        for statement in [
            format!("create table customers (id {serial}, name varchar(255) not null, city varchar(255))"),
            format!(
                "create table orders (id {serial}, customer_id {reference} not null, total integer not null, \
                 status varchar(255) not null, constraint orders_customer_id_foreign foreign key (customer_id) \
                 references customers (id))"
            ),
            format!("create table reviews (id {serial}, customer_id {reference} not null, body text not null)"),
            "insert into customers (name, city) values ('Ada', 'Paris'), ('Grace', 'Lyon'), ('Alan', null)".to_owned(),
            "insert into orders (customer_id, total, status) values (1, 120, 'paid'), (1, 80, 'pending'), \
             (2, 50, 'paid')"
                .to_owned(),
            "insert into reviews (customer_id, body) values (2, 'Parfait')".to_owned(),
        ] {
            database.execute(&statement).await?;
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
        let url = |path: &str| format!("/{}/tables{path}", config.project_id);
        let design = async |table: &str| {
            let response = app
                .get(url(&format!("/{table}/design")))
                .acting_as(&owner)
                .header("accept", "application/json")
                .await;

            response.assert_ok();

            response.json()["data"].clone()
        };

        // A new table, with a key, an index, a foreign key, a decimal with its default and a list of options.
        app.post(url(""))
            .acting_as(&owner)
            .json(json!({
                "name": "products",
                "columns": [
                    column("id", "bigInteger", json!({ "autoIncrement": true, "unsigned": true })),
                    column("customer_id", "bigInteger", json!({ "unsigned": true, "nullable": true })),
                    column("sku", "string", json!({ "length": 32 })),
                    column("price", "decimal", json!({ "precision": 8, "scale": 2, "defaultKind": "value", "default": "0" })),
                    column("kind", "enum", json!({ "options": ["book", "game"] })),
                ],
                "primaryKey": ["id"],
                "indexes": [{ "original": null, "name": null, "columns": ["sku"], "unique": true }],
                "foreignKeys": [{
                    "original": null, "name": null, "columns": ["customer_id"], "referencesTable": "customers",
                    "referencesColumns": ["id"], "onDelete": "set null", "onUpdate": null,
                }],
            }))
            .await
            .assert_ok();

        let products = design("products").await;

        assert_eq!(
            names(&products, "columns", "name"),
            ["id", "customer_id", "sku", "price", "kind"],
            "{driver:?}"
        );
        assert_eq!(products["primaryKey"], json!(["id"]), "{driver:?}");
        assert_eq!(products["columns"][3]["type"], "decimal", "{driver:?}: {products}");
        // Only MySQL and MariaDB keep a list of options as a type: the others check it, which is not read back.
        if driver != Driver::Pgsql {
            assert_eq!(
                products["columns"][4]["options"],
                json!(["book", "game"]),
                "{driver:?}: {products}"
            );
        }

        // MySQL and MariaDB index the column of a foreign key themselves.
        assert_eq!(
            names(&products, "indexes", "columns"),
            if driver == Driver::Pgsql {
                vec!["sku"]
            } else {
                vec!["customer_id", "sku"]
            },
            "{driver:?}"
        );
        assert_eq!(
            products["foreignKeys"][0]["onDelete"], "set null",
            "{driver:?}: {products}"
        );

        // A column renamed and widened, one added with a unique index, in an order of the design: PostgreSQL keeps
        // its order, and the designer offers no other.
        let mut customers = design("customers").await;
        let mut renamed = customers["columns"][1].clone();
        let email = column("email", "string", json!({ "nullable": true }));

        renamed["name"] = json!("full_name");
        renamed["changed"] = json!(true);
        renamed["length"] = json!(120);
        customers["columns"] = if driver == Driver::Pgsql {
            json!([customers["columns"][0], renamed, customers["columns"][2], email])
        } else {
            json!([customers["columns"][0], customers["columns"][2], email, renamed])
        };
        customers["indexes"] =
            json!([{ "original": null, "name": "customers_email_unique", "columns": ["email"], "unique": true }]);

        app.put(url("/customers/design"))
            .acting_as(&owner)
            .json(customers)
            .await
            .assert_ok();

        let customers = design("customers").await;

        let full_name = if driver == Driver::Pgsql { 1 } else { 3 };

        assert_eq!(
            names(&customers, "columns", "name"),
            if driver == Driver::Pgsql {
                ["id", "full_name", "city", "email"]
            } else {
                ["id", "city", "email", "full_name"]
            },
            "{driver:?}"
        );
        assert_eq!(
            customers["columns"][full_name]["length"], 120,
            "{driver:?}: {customers}"
        );

        // A foreign key added to a table that has rows.
        let mut reviews = design("reviews").await;

        reviews["foreignKeys"] = json!([{
            "original": null, "name": null, "columns": ["customer_id"], "referencesTable": "customers",
            "referencesColumns": ["id"], "onDelete": "cascade", "onUpdate": null,
        }]);
        app.put(url("/reviews/design"))
            .acting_as(&owner)
            .json(reviews)
            .await
            .assert_ok();
        assert_eq!(
            names(&design("reviews").await, "foreignKeys", "referencesTable"),
            ["customers"],
            "{driver:?}"
        );

        // A column moved first, on a table referencing another; PostgreSQL cannot move a column.
        let moved = app
            .post(url("/orders/columns/move"))
            .acting_as(&owner)
            .json(json!({ "column": "status", "after": null }))
            .await;

        if driver == Driver::Pgsql {
            moved.assert_invalid(&["design"]);
        } else {
            moved.assert_ok();
            assert_eq!(
                names(&design("orders").await, "columns", "name"),
                ["status", "id", "customer_id", "total"],
                "{driver:?}"
            );
        }

        let mut database = Database::open(&settings, &tunnels, false).await?;

        assert_eq!(database.count("customers").await?, 3, "{driver:?}");
        assert_eq!(database.count("orders").await?, 3, "{driver:?}");
        assert_eq!(database.count("reviews").await?, 1, "{driver:?}");
        assert_eq!(
            names(&design("orders").await, "foreignKeys", "referencesTable"),
            ["customers"],
            "{driver:?}"
        );
        database.close().await;
    }

    Ok(())
}
