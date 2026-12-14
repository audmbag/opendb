mod support;

use std::path::PathBuf;

use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, Project, ProjectPolicy, User};
use app::ssh::Tunnels;
use laravel::http::client::Attachment;
use laravel::model::create;
use laravel::testing::prelude::*;
use support::fake_model::{FakeModel, MODEL, Script};

/// A project whose folder is new, on a SQLite shop of three customers, with its address.
struct Shop {
    config: DriverConfig,
    folder: PathBuf,
}

impl Shop {
    async fn open(read_only: bool) -> laravel::Result<Shop> {
        let folder = std::env::temp_dir().join(format!("opendb-editor-{}", laravel::str::ulid()));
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
            "create table customers (id integer primary key, name text not null)",
            "insert into customers (id, name) values (1, 'Ada'), (2, 'Alan'), (3, 'Grace')",
        ] {
            shop.execute(statement).await?;
        }

        shop.close().await;

        let project = create!(Project::factory() {
            path: folder.to_string_lossy().into_owned(),
        })
        .await?;
        let config = create!(DriverConfig::factory() {
            project_id: project.id,
            driver_id: Driver::Sqlite,
            host: None::<String>,
            port: None::<String>,
            username: None::<String>,
            password: None::<String>,
            database: database.to_string_lossy().into_owned(),
            read_only,
        })
        .await?;

        Ok(Shop { config, folder })
    }

    fn url(&self, path: &str) -> String {
        format!("/{}{path}", self.config.project_id)
    }
}

#[laravel::test]
async fn the_editor_opens_with_the_tables_the_files_and_the_columns_once_deferred(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;
    let sql = shop.folder.join(format!(".opendb/users/{}/sql/reports", user.id));

    std::fs::create_dir_all(&sql)?;
    std::fs::write(sql.join("monthly.sql"), "select 1")?;
    std::fs::write(sql.join("notes.txt"), "not for the editor")?;

    let response = app.get(shop.url("/sql-editor")).acting_as(&user).await;
    let page = response.assert_inertia();

    page.component("projects/sql-editor/index")
        .equals("tables.0.name", "customers")
        .equals(
            "files",
            json!([{
                "id": "reports",
                "name": "reports",
                "type": "folder",
                "children": [{ "id": "reports/monthly.sql", "name": "monthly.sql", "type": "file" }],
            }]),
        )
        .missing("completion");
    page.load_deferred_props()
        .await
        .equals("completion", json!({ "customers": ["id", "name"] }));

    Ok(())
}

#[laravel::test]
async fn a_run_keeps_its_statements_in_the_history_of_the_user(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let other = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({
            "sql": "update customers set name = 'Ada L.' where id = 1;\nselect id, name from customers where id = :id",
            "bindings": { "id": "1" },
            "file": "reports/monthly.sql",
        }))
        .await
        .assert_ok()
        .assert_json(json!({
            "data": {
                "results": [
                    { "columns": null, "affected": 1 },
                    {
                        "columns": ["id", "name"],
                        "rows": [[1, "Ada L."]],
                        "source": { "table": "customers", "primaryKey": ["id"] },
                    },
                ],
                "error": null,
                "transaction": null,
                "readOnly": false,
            }
        }));

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({ "sql": "select missing from customers" }))
        .await
        .assert_ok()
        .assert_json_path("data.error.index", 1);

    app.get(shop.url("/sql-editor/history"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_count_at("data", 2)
        .assert_json_path("data.0.succeeded", false)
        .assert_json_path_where("data.0.error", |error: String| error.contains("missing"))
        .assert_json_path("data.1.file", "reports/monthly.sql")
        .assert_json_path("data.1.statements", 2)
        .assert_json_path("data.1.rows", 1);

    app.get(shop.url("/sql-editor/history?search=update"))
        .acting_as(&user)
        .await
        .assert_json_count_at("data", 1);

    app.get(shop.url("/sql-editor/history"))
        .acting_as(&other)
        .await
        .assert_json_count_at("data", 0);

    app.delete(shop.url("/sql-editor/history"))
        .acting_as(&user)
        .await
        .assert_ok();

    app.get(shop.url("/sql-editor/history"))
        .acting_as(&user)
        .await
        .assert_json_count_at("data", 0);

    Ok(())
}

#[laravel::test]
async fn a_failed_atomic_run_and_a_dry_run_keep_nothing(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;
    let names = json!({ "sql": "select name from customers order by id" });

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({
            "sql": "delete from customers where id = 1; insert into customers (id) values (9)",
            "mode": "atomic",
        }))
        .await
        .assert_ok()
        .assert_json_path("data.error.index", 2)
        .assert_json_path("data.transaction", "rolled_back");

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({ "sql": "drop table customers; select 1 as one", "mode": "dry_run" }))
        .await
        .assert_ok()
        .assert_json_path("data.results.1.rows", json!([[1]]))
        .assert_json_path("data.transaction", "rolled_back");

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(names.clone())
        .await
        .assert_json_path("data.results.0.rows", json!([["Ada"], ["Alan"], ["Grace"]]));

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({ "sql": "delete from customers where id = 3", "mode": "atomic" }))
        .await
        .assert_json_path("data.transaction", "committed");

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(names)
        .await
        .assert_json_path("data.results.0.rows", json!([["Ada"], ["Alan"]]));

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({ "sql": "select 1", "mode": "later" }))
        .await
        .assert_unprocessable();

    Ok(())
}

#[laravel::test]
async fn a_parameter_without_value_is_reported_on_its_statement(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({
            "sql": "select ':id' as text, name from customers where id = :id -- :other",
            "bindings": { "id": null },
        }))
        .await
        .assert_ok()
        .assert_json_path("data.results.0.rows", json!([]))
        .assert_json_path("data.error", json!(null));

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({ "sql": "select 1; select :missing" }))
        .await
        .assert_ok()
        .assert_json_path("data.error.index", 2)
        .assert_json_path_where("data.error.message", |message: String| {
            message.contains("missing_parameters") && message.contains("missing")
        });

    Ok(())
}

#[laravel::test]
async fn a_read_only_project_runs_only_reads_in_the_editor_and_in_the_console(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(true).await?;

    for url in [shop.url("/sql-editor/run"), shop.url("/database/query")] {
        app.post(url)
            .acting_as(&user)
            .json(json!({ "sql": "select count(*) as count from customers; delete from customers" }))
            .await
            .assert_ok()
            .assert_json_path("data.results", json!([]))
            .assert_json_path("data.error.index", 2)
            .assert_json_path_where("data.error.message", |message: String| message.contains("read_only"));
    }

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({ "sql": "select id, name from customers" }))
        .await
        .assert_json_path("data.results.0.source", json!(null))
        .assert_json_path("data.readOnly", true);

    app.put(format!("/projects/{}/settings/read-only", shop.config.project_id))
        .acting_as(&user)
        .json(json!({ "readOnly": false }))
        .await
        .assert_ok()
        .assert_json_path("data.readOnly", false);

    app.post(shop.url("/database/query"))
        .acting_as(&user)
        .json(json!({ "sql": "delete from customers where id = 3" }))
        .await
        .assert_json_path("data.results.0.affected", 1);

    Ok(())
}

#[laravel::test]
async fn a_read_only_project_refuses_every_change_of_its_database(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(true).await?;
    let project = Project::find_or_fail(shop.config.project_id).await?;
    let refusal = json!({ "key": "projects.errors.read_only" }).to_string();

    app.get(shop.url("/tables"))
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("auth.privileges.project.readOnly", true);
    assert!(!user.can(ProjectPolicy::write_with_agent, &project).await?);

    for response in [
        app.post(shop.url("/tables/customers/changes"))
            .acting_as(&user)
            .header("accept", "application/json")
            .json(json!({ "changes": [] }))
            .await,
        app.post(shop.url("/tables"))
            .acting_as(&user)
            .header("accept", "application/json")
            .json(json!({}))
            .await,
        app.delete(shop.url("/tables/customers"))
            .acting_as(&user)
            .header("accept", "application/json")
            .await,
        app.post(shop.url("/import"))
            .acting_as(&user)
            .header("accept", "application/json")
            .form([("sql", "delete from customers"), ("mode", "stop")])
            .await,
        app.post(shop.url("/tables/customers/import"))
            .acting_as(&user)
            .header("accept", "application/json")
            .attach("file", Attachment::from_data(b"name\nLinus\n".to_vec(), "people.csv"))
            .form([("delimiter", ","), ("header", "1")])
            .await,
    ] {
        response
            .assert_forbidden()
            .assert_json_path("message", refusal.as_str());
    }

    // Reading stays open: the export of a table runs.
    app.get(shop.url("/tables/customers/export?format=csv"))
        .acting_as(&user)
        .await
        .assert_ok();

    app.put(format!("/projects/{}/settings/read-only", shop.config.project_id))
        .acting_as(&user)
        .json(json!({ "readOnly": false }))
        .await
        .assert_ok();

    assert!(user.can(ProjectPolicy::write_with_agent, &project).await?);
    app.post(shop.url("/import"))
        .acting_as(&user)
        .form([("sql", "delete from customers where id = 3"), ("mode", "stop")])
        .await
        .assert_ok()
        .assert_json_path("data.executed", 1);

    Ok(())
}

#[laravel::test]
async fn the_console_of_the_tables_page_keeps_no_history(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;

    app.post(shop.url("/database/query"))
        .acting_as(&user)
        .json(json!({ "sql": "select name from customers where id = 2" }))
        .await
        .assert_ok()
        .assert_json_path("data.results.0.rows", json!([["Alan"]]));

    app.post(shop.url("/database/query"))
        .acting_as(&user)
        .json(json!({ "sql": "  " }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["sql"]);

    app.get(shop.url("/sql-editor/history"))
        .acting_as(&user)
        .await
        .assert_json_count_at("data", 0);

    Ok(())
}

#[laravel::test]
async fn the_rows_beyond_the_first_ones_and_the_download_read_every_row(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;

    app.post(shop.url("/sql-editor/rows"))
        .acting_as(&user)
        .json(json!({ "sql": "select name from customers where id > :id order by id", "bindings": { "id": "0" }, "offset": 1 }))
        .await
        .assert_ok()
        .assert_json_path("data.rows", json!([["Alan"], ["Grace"]]));

    app.post(shop.url("/sql-editor/rows"))
        .acting_as(&user)
        .json(json!({ "sql": "delete from customers", "offset": 0 }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["query"]);

    let download = app
        .post(shop.url("/sql-editor/export"))
        .acting_as(&user)
        .json(json!({ "sql": "select id, name from customers order by id", "format": "csv", "name": "reports/Monthly Sales.sql" }))
        .await;

    download.assert_ok().assert_download("monthly-sales.csv");
    assert_eq!(download.text(), "id,name\n1,Ada\n2,Alan\n3,Grace\n");

    app.post(shop.url("/sql-editor/export"))
        .acting_as(&user)
        .json(json!({ "sql": "select 1", "format": "xml" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["format"]);

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&user)
        .json(json!({ "sql": "select count(*) from customers" }))
        .await
        .assert_json_path("data.results.0.rows", json!([[3]]));

    Ok(())
}

#[laravel::test]
async fn the_files_of_the_editor_are_created_saved_renamed_and_deleted(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;
    let files = shop.url("/sql-editor/files");

    app.post(&files)
        .acting_as(&user)
        .json(json!({ "locale": "fr" }))
        .await
        .assert_status(201)
        .assert_json_path("data.name", "sans-titre-1.sql")
        .assert_json_path("data.sql", "");

    app.post(&files)
        .acting_as(&user)
        .json(json!({ "sql": "select * from customers", "folder": "reports" }))
        .await
        .assert_status(201)
        .assert_json_path("data.name", "reports/untitled-1.sql");

    app.post(&files)
        .acting_as(&user)
        .json(json!({ "folder": "../elsewhere" }))
        .await
        .assert_unprocessable();

    let file = format!("{files}/reports/untitled-1.sql");
    let read = app.get(&file).acting_as(&user).await;

    read.assert_ok().assert_json_path("data.sql", "select * from customers");

    let version = read.json()["data"]["version"].as_str().unwrap_or_default().to_owned();

    app.put(&file)
        .acting_as(&user)
        .json(json!({ "sql": "  ", "version": version }))
        .await
        .assert_ok();

    let disk = shop
        .folder
        .join(format!(".opendb/users/{}/sql/reports/untitled-1.sql", user.id));

    assert_eq!(std::fs::read_to_string(&disk)?, "  ");

    app.put(&file)
        .acting_as(&user)
        .json(json!({ "sql": "select 2", "version": version }))
        .await
        .assert_status(409);

    assert_eq!(std::fs::read_to_string(&disk)?, "  ");

    app.patch(&file)
        .acting_as(&user)
        .json(json!({ "name": "archive/old.sql" }))
        .await
        .assert_ok()
        .assert_json_path("data.name", "archive/old.sql");

    app.patch(format!("{files}/archive/old.sql"))
        .acting_as(&user)
        .json(json!({ "name": "../../escape.sql" }))
        .await
        .assert_unprocessable();

    app.get(format!("{files}/notes.txt"))
        .acting_as(&user)
        .header("Accept", "application/json")
        .await
        .assert_unprocessable()
        .assert_invalid(&["file"]);

    app.delete(format!("{files}/archive/old.sql"))
        .acting_as(&user)
        .await
        .assert_ok();

    app.get(format!("{files}/archive/old.sql"))
        .acting_as(&user)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn the_snippets_of_the_user_are_saved_and_checked(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;
    let snippets = shop.url("/sql-editor/snippets");

    app.get(&snippets)
        .acting_as(&user)
        .await
        .assert_json(json!({ "data": { "snippets": [], "hidden": [], "invalid": false } }));

    app.put(&snippets)
        .acting_as(&user)
        .json(json!({
            "snippets": [{ "label": "recent", "detail": "Recent rows", "template": "select * from ${1:table} limit 10" }],
            "hidden": ["sel"],
        }))
        .await
        .assert_ok()
        .assert_json_path("data.snippets.0.label", "recent")
        .assert_json_path("data.hidden", json!(["sel"]));

    app.put(&snippets)
        .acting_as(&user)
        .json(json!({ "snippets": [{ "label": "two words", "template": "x" }, { "label": "", "template": "y" }] }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["snippets.0.label", "snippets.1.label"]);

    app.get(&snippets)
        .acting_as(&user)
        .await
        .assert_json_path("data.snippets.0.label", "recent");

    Ok(())
}

#[laravel::test]
async fn the_agent_reviews_a_statement_and_needs_the_error_to_fix_it(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        title: r#"{"explanation":"The column is called name.","sql":"select name from customers"}"#,
        ..Script::default()
    })
    .await;
    let provider = fake.provider().await?;
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;
    let review = shop.url("/sql-editor/review");

    app.post(&review)
        .acting_as(&user)
        .json(json!({
            "provider": provider.id,
            "model": MODEL,
            "mode": "fix",
            "sql": "select nam from customers",
            "error": "no such column: nam",
        }))
        .await
        .assert_ok()
        .assert_json(json!({
            "data": { "explanation": "The column is called name.", "sql": "select name from customers" }
        }));

    app.post(&review)
        .acting_as(&user)
        .json(json!({ "provider": provider.id, "model": MODEL, "mode": "fix", "sql": "select nam from customers" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["error"]);

    app.post(&review)
        .acting_as(&user)
        .json(json!({ "provider": provider.id, "model": MODEL, "mode": "rewrite", "sql": "select 1" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["mode"]);

    Ok(())
}

#[laravel::test]
async fn the_agent_writes_the_statements_the_user_describes_in_the_console(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        title: r#"{"sql":"select count(*) from customers","explanation":"Counts the customers."}"#,
        ..Script::default()
    })
    .await;
    let provider = fake.provider().await?;
    let user = User::factory().root().create().await?;
    let shop = Shop::open(false).await?;

    app.post(shop.url("/database/query/write"))
        .acting_as(&user)
        .json(json!({ "provider": provider.id, "model": MODEL, "prompt": "How many customers?" }))
        .await
        .assert_ok()
        .assert_json_path("data.sql", "select count(*) from customers");

    app.post(shop.url("/database/query/write"))
        .acting_as(&user)
        .json(json!({ "provider": provider.id, "model": MODEL, "prompt": "" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["prompt"]);

    Ok(())
}
