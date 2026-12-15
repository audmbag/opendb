use std::path::PathBuf;

use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, Project, User};
use app::privileges::{self, Grantee, Privilege};
use app::ssh::Tunnels;
use laravel::model::create;
use laravel::testing::prelude::*;

/// A project named « Boutique d'Ada », whose folder is new, on a SQLite shop: customers, their orders, and notes on the
/// orders hidden from the agent.
struct Shop {
    project: Project,
    owner: User,
    folder: PathBuf,
}

impl Shop {
    async fn open() -> laravel::Result<Shop> {
        let folder = std::env::temp_dir().join(format!("opendb-erd-{}", laravel::str::ulid()));
        let database = folder.join("shop.sqlite");

        std::fs::create_dir_all(&folder)?;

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
            "create table customers (id integer primary key, name text not null default 'Ada')",
            "create table orders (id integer primary key, customer_id integer not null references customers (id) \
             on delete cascade, total real not null)",
            "create table notes (id integer primary key, order_id integer not null references orders (id), body text)",
        ] {
            shop.execute(statement).await?;
        }

        shop.close().await;

        let project = create!(Project::factory() {
            name: "Boutique d'Ada",
            path: folder.to_string_lossy().into_owned(),
        })
        .await?;
        create!(DriverConfig::factory() {
            project_id: project.id,
            driver_id: Driver::Sqlite,
            host: None::<String>,
            port: None::<String>,
            username: None::<String>,
            password: None::<String>,
            database: database.to_string_lossy().into_owned(),
            disabled_tables: vec!["notes".to_owned()],
        })
        .await?;
        let owner = User::find_or_fail(project.user_id).await?;

        Ok(Shop { project, owner, folder })
    }

    fn url(&self, path: &str) -> String {
        format!("/{}{path}", self.project.id)
    }
}

#[laravel::test]
async fn the_erd_shows_every_table_with_its_keys_then_the_findings_of_the_doctor(
    app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    let response = app.get(shop.url("/erd")).acting_as(&shop.owner).await;
    let page = response.assert_inertia();

    // The notes stay in the diagram: only the agent does not see them.
    page.component("projects/erd/index")
        .has_count("tables", 3)
        .equals("schema.0.name", "customers")
        .equals(
            "schema.0.columns.1",
            json!({ "name": "name", "type": "TEXT", "nullable": false, "default": "'Ada'" }),
        )
        .equals("schema.1.name", "notes")
        .equals(
            "schema.2.foreign_keys",
            json!([{
                "name": "orders_fk_0",
                "columns": ["customer_id"],
                "references_table": "customers",
                "references_columns": ["id"],
                "on_update": "no action",
                "on_delete": "cascade",
            }]),
        )
        .equals("layout", json!([]))
        .equals("connectionError", json!(null))
        .missing("diagnostics");

    let page = page.load_deferred_props().await;

    // The errors come first, by table: the unindexed keys of the notes and of the orders, then the money as a float.
    page.equals("diagnostics.findings.0.code", "TRUSS-IDX-001")
        .equals("diagnostics.findings.0.table", "notes")
        .equals("diagnostics.findings.1.code", "TRUSS-IDX-001")
        .equals("diagnostics.findings.1.table", "orders")
        .equals("diagnostics.findings.2.code", "TRUSS-TYP-001")
        .equals("diagnostics.findings.2.column", "total");

    Ok(())
}

#[laravel::test]
async fn the_places_of_the_moved_tables_are_kept_for_their_user(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    app.put(shop.url("/erd/layout"))
        .acting_as(&shop.owner)
        .json(json!({ "positions": [
            { "table": "orders", "x": 120.456, "y": "-40" },
            { "table": "customers", "x": 0, "y": 10.5 },
        ] }))
        .await
        .assert_ok()
        .assert_json(json!({ "data": [
            { "table": "customers", "x": 0.0, "y": 10.5 },
            { "table": "orders", "x": 120.46, "y": -40.0 },
        ] }));

    let file = shop.folder.join(format!(".opendb/users/{}/erd.json", shop.owner.id));

    assert!(std::fs::read_to_string(&file)?.contains("\"orders\""));
    app.get(shop.url("/erd"))
        .acting_as(&shop.owner)
        .await
        .assert_inertia()
        .has_count("layout", 2);

    app.put(shop.url("/erd/layout"))
        .acting_as(&shop.owner)
        .json(json!({ "positions": [
            { "table": "orders", "x": 1, "y": 2 },
            { "table": "orders", "x": "far", "y": 2 },
        ] }))
        .await
        .assert_invalid(&["positions.1.table", "positions.1.x"]);

    app.put(shop.url("/erd/layout"))
        .acting_as(&shop.owner)
        .json(json!({}))
        .await
        .assert_invalid(&["positions"]);

    // Without any place, the diagram lays itself out again.
    app.put(shop.url("/erd/layout"))
        .acting_as(&shop.owner)
        .json(json!({ "positions": [] }))
        .await
        .assert_ok()
        .assert_json(json!({ "data": [] }));

    assert!(!file.exists());

    Ok(())
}

#[laravel::test]
async fn the_structure_is_downloaded_as_text_named_after_the_project(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    let markdown = app
        .post(shop.url("/erd/export"))
        .acting_as(&shop.owner)
        .json(json!({ "format": "markdown" }))
        .await;

    markdown.assert_ok().assert_download("schema-boutique-dada.md");
    assert_eq!(markdown.header("content-type"), Some("text/markdown; charset=UTF-8"));
    assert!(markdown.text().starts_with("# Data dictionary\n"));

    let dbml = app
        .post(shop.url("/erd/export"))
        .acting_as(&shop.owner)
        .json(json!({ "format": "dbml" }))
        .await;

    dbml.assert_ok().assert_download("schema-boutique-dada.dbml");
    assert!(dbml.text().contains("Ref: orders.customer_id > customers.id"));

    app.post(shop.url("/erd/export"))
        .acting_as(&shop.owner)
        .json(json!({ "format": "pdf" }))
        .await
        .assert_invalid(&["format"]);

    Ok(())
}

#[laravel::test]
async fn the_diagram_of_the_chat_leaves_out_the_tables_hidden_from_the_agent(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    app.get(shop.url("/schema/database"))
        .acting_as(&shop.owner)
        .await
        .assert_ok()
        .assert_json_path("data.0.name", "customers")
        .assert_json_path("data.1.name", "orders");

    app.get(shop.url("/schema/table/orders?withRelatedTables=true"))
        .acting_as(&shop.owner)
        .await
        .assert_ok()
        .assert_json_path("data.0.name", "customers")
        .assert_json_path("data.1.name", "orders");

    app.get(shop.url("/schema/table/orders"))
        .acting_as(&shop.owner)
        .await
        .assert_ok()
        .assert_json_path("data.0.name", "orders");

    app.get(shop.url("/schema/table/notes"))
        .acting_as(&shop.owner)
        .header("accept", "application/json")
        .await
        .assert_not_found();

    // The Structure view of Tables, which lists the notes, draws them with the tables they reference.
    app.get(shop.url("/schema/table/notes?withRelatedTables=1&withAgentHiddenTables=1"))
        .acting_as(&shop.owner)
        .await
        .assert_ok()
        .assert_json_path("data.0.name", "notes")
        .assert_json_path("data.1.name", "orders");

    Ok(())
}

#[laravel::test]
async fn the_erd_leaves_out_the_tables_out_of_reach_of_the_user(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let alice = create!(User::factory() { name: "alice" }).await?;

    privileges::grant(
        None,
        &Grantee::User(alice.clone()),
        &[Privilege::Select],
        Some(&shop.project),
        Some("orders"),
        false,
    )
    .await
    .map_err(|error| laravel::Error::msg(format!("{error:?}")))?;

    // The key to the customers is gone with them: it could not be followed.
    app.get(shop.url("/erd"))
        .acting_as(&alice)
        .await
        .assert_inertia()
        .has_count("schema", 1)
        .equals("schema.0.name", "orders")
        .equals("schema.0.foreign_keys", json!([]));

    app.post(shop.url("/erd/export"))
        .acting_as(&alice)
        .json(json!({ "format": "json" }))
        .await
        .assert_ok()
        .assert_download("schema-boutique-dada.json");

    app.get(shop.url("/schema/table/customers"))
        .acting_as(&alice)
        .header("accept", "application/json")
        .await
        .assert_not_found();

    Ok(())
}

/// The servers of the tests, started apart: MySQL 8 on 53306, MariaDB on 53307 and PostgreSQL 16 on 55432.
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
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers of the tests"]
async fn the_export_carries_the_comments_of_the_database(app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_erd_{}", laravel::str::ulid().to_string().to_lowercase());
        let settings = server(driver, &name);

        app::cloning::connection::create_database(&settings, &tunnels).await?;

        let mut database = Database::open(&settings, &tunnels, false).await?;
        let statements: &[&str] = match driver {
            Driver::Pgsql => &[
                "create table customers (id int primary key, name text, email text)",
                "comment on table customers is 'Who buys'",
                "comment on column customers.name is 'Ada''s \"full\"\nname'",
            ],
            _ => &[
                "create table customers (id int primary key, name text comment 'Ada''s \"full\"\nname', email text) \
                 comment 'Who buys'",
            ],
        };

        for statement in statements {
            database.execute(statement).await?;
        }

        database.close().await;

        let project = create!(Project::factory() { name: format!("Boutique {driver:?}") }).await?;
        create!(DriverConfig::factory() {
            project_id: project.id,
            driver_id: driver,
            host: settings.host.clone(),
            port: settings.port.clone(),
            username: settings.username.clone(),
            password: settings.password.clone(),
            database: name.clone(),
        })
        .await?;
        let owner = User::find_or_fail(project.user_id).await?;
        let export = |format: &'static str| {
            app.post(format!("/{}/erd/export", project.id))
                .acting_as(&owner)
                .json(json!({ "format": format }))
        };

        let dbml = export("dbml").await.assert_ok().text();
        assert!(
            dbml.contains("  name text [note: 'Ada\\'s \"full\" name']\n  email text\n  Note: 'Who buys'\n}"),
            "{driver:?}: {dbml}"
        );

        let markdown = export("markdown").await.assert_ok().text();
        assert!(
            markdown.contains("## customers\n\n> Who buys\n\n| Column | Type | Null | Default | Key | Description |\n"),
            "{driver:?}: {markdown}"
        );
        assert!(
            markdown.contains(" | Ada's \"full\" name |\n"),
            "{driver:?}: {markdown}"
        );

        let json: serde_json::Value = serde_json::from_str(&export("json").await.assert_ok().text())?;
        assert_eq!(json[0]["annotation"], "Who buys", "{driver:?}");
        assert_eq!(
            json[0]["columns"][1]["annotation"], "Ada's \"full\"\nname",
            "{driver:?}"
        );
        assert!(json[0]["columns"][2].get("annotation").is_none(), "{driver:?}");

        let mut server_database = Database::open(
            &ConnectionSettings {
                database: if driver == Driver::Pgsql { "postgres" } else { "mysql" }.to_owned(),
                ..settings.clone()
            },
            &tunnels,
            false,
        )
        .await?;
        let quoted = app::cloning::connection::quote(app::cloning::schema::Family::of(driver), &name);
        server_database.execute(&format!("drop database {quoted}")).await?;
        server_database.close().await;
    }

    Ok(())
}
