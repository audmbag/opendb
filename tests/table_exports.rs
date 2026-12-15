use std::path::PathBuf;

use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, Project, User};
use app::privileges::{self, Grantee, Privilege};
use app::ssh::Tunnels;
use laravel::model::create;
use laravel::testing::prelude::*;

fn sqlite(path: &str) -> ConnectionSettings {
    ConnectionSettings {
        driver: Driver::Sqlite,
        host: None,
        port: None,
        username: None,
        password: None,
        database: path.to_owned(),
        ssh: None,
        trusted_host_key: None,
    }
}

/// A SQLite shop: two customers, their email unique, and a note with bytes.
async fn shop_database() -> laravel::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut shop = Database::open(&sqlite(&path.to_string_lossy()), &tunnels, true).await?;

    for statement in [
        "create table customers (id integer primary key, email varchar(80) not null unique, name text)",
        "insert into customers (id, email, name) values (1, 'ada@example.com', 'Ada'), (2, 'alan@example.com', 'Alan')",
        "create table notes (id integer primary key, body text, scan blob)",
        "insert into notes (body, scan) values ('a, \"b\"', x'00ff')",
    ] {
        shop.execute(statement).await?;
    }

    shop.close().await;

    Ok(path)
}

/// The shop of its owner, who holds every privilege on it, and alice, who holds none yet.
struct Shop {
    project: Project,

    owner: User,
    alice: User,
}

impl Shop {
    async fn open() -> laravel::Result<Self> {
        let database = shop_database().await?.to_string_lossy().into_owned();
        let config = create!(DriverConfig::factory() {
            driver_id: Driver::Sqlite,
            host: None::<String>,
            port: None::<String>,
            username: None::<String>,
            password: None::<String>,
            database: database.clone(),
        })
        .await?;
        let project = Project::find_or_fail(config.project_id).await?;
        let owner = User::find_or_fail(project.user_id).await?;
        let alice = create!(User::factory() { name: "alice" }).await?;

        Ok(Self { project, owner, alice })
    }

    fn url(&self, path: &str) -> String {
        format!("/{}{path}", self.project.id)
    }

    async fn grant(&self, privileges: &[Privilege], table: Option<&str>) -> laravel::Result<()> {
        privileges::grant(
            None,
            &Grantee::User(self.alice.clone()),
            privileges,
            Some(&self.project),
            table,
            false,
        )
        .await
        .map_err(|error| laravel::Error::msg(format!("{error:?}")))
    }
}

#[laravel::test]
async fn the_chosen_tables_are_downloaded_as_a_sql_script(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let response = app
        .post(shop.url("/export"))
        .acting_as(&shop.owner)
        .json(json!({
            "tables": [{ "name": "customers", "schema": true, "data": true }, { "name": "notes", "schema": true, "data": false }],
            "format": "sql",
            "compression": "none",
        }))
        .await;

    response.assert_ok();

    let script = response.text();

    assert!(script.contains("CREATE TABLE IF NOT EXISTS customers"), "{script}");
    assert!(script.contains("'ada@example.com'"), "{script}");
    assert!(script.contains("CREATE TABLE IF NOT EXISTS notes"), "{script}");
    assert!(!script.contains("00FF") && !script.contains("00ff"), "{script}");
    assert!(
        response
            .header("content-disposition")
            .is_some_and(|disposition| disposition.contains(".sql")),
        "{:?}",
        response.header("content-disposition")
    );

    app.post(shop.url("/export"))
        .acting_as(&shop.owner)
        .json(json!({ "tables": [{ "name": "missing" }], "format": "sql", "compression": "zip" }))
        .await
        .assert_not_found();

    // A refusal of the export is a message the page translates.
    app.post(shop.url("/export"))
        .acting_as(&shop.owner)
        .json(json!({
            "tables": [{ "name": "customers", "schema": false, "data": false }],
            "format": "sql",
            "compression": "none",
        }))
        .await
        .assert_status(422)
        .assert_json_path(
            "errors.export.0",
            json!({ "key": "exports.errors.nothing_selected", "params": {} }).to_string(),
        );

    Ok(())
}

#[laravel::test]
async fn the_view_of_a_table_is_downloaded_as_csv_or_json(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let filter = "filters%5B0%5D%5Bcolumn%5D=name&filters%5B0%5D%5Boperator%5D=%3D&filters%5B0%5D%5Bvalue%5D=Alan";

    app.get(shop.url(&format!("/tables/customers/export?{filter}&format=csv")))
        .acting_as(&shop.owner)
        .await
        .assert_ok()
        .assert_download("customers.csv");

    let csv = app
        .get(shop.url(&format!("/tables/customers/export?{filter}&format=csv")))
        .acting_as(&shop.owner)
        .await
        .text();

    assert_eq!(csv, "id,email,name\n2,alan@example.com,Alan\n");

    let rows = app
        .get(shop.url("/tables/notes/export?format=json&sorts%5B0%5D%5Bcolumn%5D=id&sorts%5B0%5D%5Bdirection%5D=desc"))
        .acting_as(&shop.owner)
        .await
        .json();

    assert_eq!(rows, json!([{ "id": 1, "body": "a, \"b\"", "scan": "0x00FF" }]));

    Ok(())
}

#[laravel::test]
async fn an_export_needs_export_on_each_table(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select], Some("customers")).await?;

    app.get(shop.url("/tables/customers/export?format=csv"))
        .acting_as(&shop.alice)
        .await
        .assert_forbidden();

    shop.grant(&[Privilege::Export], Some("customers")).await?;

    app.get(shop.url("/tables/customers/export?format=csv"))
        .acting_as(&shop.alice)
        .await
        .assert_ok();

    app.post(shop.url("/export"))
        .acting_as(&shop.alice)
        .json(
            json!({ "tables": [{ "name": "customers" }, { "name": "notes" }], "format": "csv", "compression": "zip" }),
        )
        .await
        .assert_not_found();

    app.post(shop.url("/export"))
        .acting_as(&shop.alice)
        .json(json!({ "tables": [{ "name": "customers" }], "format": "csv", "compression": "zip" }))
        .await
        .assert_ok()
        .assert_header_contains("content-disposition", ".zip");

    Ok(())
}
