use std::io::Read;
use std::path::{Path, PathBuf};

use app::ai::instructions::AccessMode;
use app::ai::tools::Toolbox;
use app::cloning::connection::Database;
use app::models::{
    ConnectionSettings, Conversation, ConversationMessage, Driver, DriverConfig, MessagePart, Project, Role, ToolPart,
    ToolState, User,
};
use app::ssh::Tunnels;
use app::tables::Schemas;
use laravel::db::Json as JsonColumn;
use laravel::db::sqlx::{self, Row};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::Value;

fn sqlite(path: &Path) -> ConnectionSettings {
    ConnectionSettings {
        driver: Driver::Sqlite,
        host: None,
        port: None,
        username: None,
        password: None,
        database: path.to_string_lossy().into_owned(),
        ssh: None,
        trusted_host_key: None,
    }
}

/// An order read back from the database: id, total, note, doubled total and receipt.
type OrderRow = (i64, f64, Option<String>, f64, Option<Vec<u8>>);

/// A SQLite shop: two customers, three orders with an index, a computed column and bytes, and secret notes.
async fn shop_database() -> laravel::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut shop = Database::open(&sqlite(&path), &tunnels, true).await?;

    for statement in [
        "create table customers (id integer primary key, email varchar(80) not null unique, name text)",
        "create table orders (id integer primary key, customer_id integer not null references customers (id), \
         total real not null, note text, doubled real generated always as (total * 2), receipt blob)",
        "create index orders_total on orders (total)",
        "create table notes (id integer primary key, body text)",
        "insert into customers (id, email, name) values (1, 'ada@example.com', 'Ada'), (2, 'alan@example.com', null)",
        "insert into orders (id, customer_id, total, note, receipt) values (1, 1, 10.5, 'it''s \"paid\", thanks', x'00ff'), \
         (2, 1, 20, null, null), (3, 2, 30, 'gift', null)",
        "insert into notes (id, body) values (1, 'secret')",
    ] {
        shop.execute(statement).await?;
    }

    shop.close().await;

    Ok(path)
}

/// A project working in its own folder, connected to the shop, its notes hidden from the agent.
async fn shop_config() -> laravel::Result<(DriverConfig, PathBuf)> {
    let database = shop_database().await?;
    let root = std::env::temp_dir().join(format!("opendb-work-{}", laravel::str::ulid()));

    std::fs::create_dir_all(&root)?;

    let config = create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: database.to_string_lossy().into_owned(),
        disabled_tables: vec!["notes".to_owned()],
    })
    .await?;
    let mut project = Project::find_or_fail(config.project_id).await?;

    update!(project {
        path: root.to_string_lossy().into_owned()
    })
    .await?;

    Ok((config, root))
}

async fn toolbox(config: DriverConfig, root: &Path, user_id: u64) -> laravel::Result<Toolbox> {
    Ok(Toolbox::new(
        AccessMode::ReadWrite,
        Some(config),
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    )
    .with_files(&root.to_string_lossy(), user_id))
}

async fn call(tools: &mut Toolbox, arguments: Value) -> laravel::Result<Value> {
    Ok(serde_json::from_str(&tools.call("ExportDatabase", &arguments).await)?)
}

/// The archive the call wrote, in the working folder.
fn archive(root: &Path, output: &Value) -> PathBuf {
    root.join(output["path"].as_str().expect("the export gives its path"))
}

/// The files of a zip archive, by name.
fn unzipped(path: &Path) -> laravel::Result<Vec<(String, String)>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let mut files = Vec::new();

    for index in 0..archive.len() {
        let mut file = archive.by_index(index)?;
        let mut content = String::new();

        file.read_to_string(&mut content)?;
        files.push((file.name()?.into_owned(), content));
    }

    Ok(files)
}

#[laravel::test]
async fn an_sql_dump_rebuilds_the_tables_and_their_rows(_app: Application) -> laravel::Result<()> {
    let (config, root) = shop_config().await?;
    let mut tools = toolbox(config, &root, 7).await?;

    let output = call(&mut tools, json!({ "format": "sql", "output": "none" })).await?;

    assert_eq!(output["success"], true, "{output}");
    assert_eq!(output["tables"], "all");
    assert_eq!(
        (output["format"].as_str(), output["output"].as_str()),
        (Some("sql"), Some("none"))
    );

    let path = archive(&root, &output);
    let name = path.file_name().unwrap().to_string_lossy().into_owned();

    assert!(output["path"].as_str().unwrap().starts_with(".opendb/users/7/exports/"));
    assert!(name.starts_with("opendb-test-") && name.ends_with(".sql"), "{name}");
    assert_eq!(output["bytes"], std::fs::metadata(&path)?.len());
    assert_eq!(
        std::fs::read_to_string(path.with_file_name(".gitignore"))?,
        "# The exports of opendb are never versioned.\n*\n"
    );

    let dump = std::fs::read_to_string(&path)?;

    assert!(dump.starts_with("-- Dump generated by opendb for SQLite\n"), "{dump}");
    assert!(!dump.contains("notes"), "the hidden table is left out: {dump}");
    assert!(
        dump.find("CREATE TABLE IF NOT EXISTS customers").unwrap()
            < dump.find("CREATE TABLE IF NOT EXISTS orders").unwrap()
    );

    // Loaded into an empty database, the dump gives back the tables, their index and their rows.
    let copy = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut database = Database::open(&sqlite(&copy), &tunnels, true).await?;

    database.execute(&dump).await?;

    let Database::Sqlite(connection) = &mut database else {
        unreachable!()
    };
    let rows: Vec<OrderRow> = sqlx::query_as("select id, total, note, doubled, receipt from orders order by id")
        .fetch_all(&mut *connection)
        .await?;
    let index: Option<String> =
        sqlx::query_scalar("select name from sqlite_schema where type = 'index' and name = 'orders_total'")
            .fetch_optional(&mut *connection)
            .await?;
    let names: Vec<Option<String>> = sqlx::query("select name from customers order by id")
        .fetch_all(&mut *connection)
        .await?
        .iter()
        .map(|row| row.get(0))
        .collect();

    assert_eq!(
        rows,
        [
            (
                1,
                10.5,
                Some("it's \"paid\", thanks".to_owned()),
                21.0,
                Some(vec![0, 255])
            ),
            (2, 20.0, None, 40.0, None),
            (3, 30.0, Some("gift".to_owned()), 60.0, None),
        ]
    );
    assert_eq!(index.as_deref(), Some("orders_total"));
    assert_eq!(names, [Some("Ada".to_owned()), None]);

    // Loaded again, it makes nothing twice.
    assert!(
        database
            .execute(&dump)
            .await
            .is_err_and(|error| error.to_string().contains("UNIQUE"))
    );

    database.close().await;

    Ok(())
}

#[laravel::test]
async fn a_csv_export_has_a_file_for_each_table_and_the_schema_apart(_app: Application) -> laravel::Result<()> {
    let (config, root) = shop_config().await?;
    let mut tools = toolbox(config, &root, 7).await?;

    let output = call(
        &mut tools,
        json!({
            "format": "csv",
            "output": "zip",
            "onlyTables": [
                { "table": "orders", "schema": false, "data": true },
                { "table": "customers", "schema": true, "data": false },
            ],
        }),
    )
    .await?;

    assert_eq!(output["tables"], json!(["orders", "customers"]), "{output}");

    let files = unzipped(&archive(&root, &output))?;
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();

    assert_eq!(names, ["schema.sql", "orders.csv"]);
    assert!(
        files[0].1.contains("CREATE TABLE IF NOT EXISTS customers"),
        "{}",
        files[0].1
    );
    assert!(!files[0].1.contains("INSERT"));
    assert_eq!(
        files[1].1,
        "id,customer_id,total,note,doubled,receipt\n\
         1,1,10.5,\"it's \"\"paid\"\", thanks\",21,\\x00ff\n\
         2,1,20,,40,\n\
         3,2,30,gift,60,\n"
    );

    Ok(())
}

#[laravel::test]
async fn the_rows_of_a_query_are_exported_as_csv(_app: Application) -> laravel::Result<()> {
    let (config, root) = shop_config().await?;
    let mut tools = toolbox(config, &root, 7).await?;

    let output = call(
        &mut tools,
        json!({ "query": "select id, total from orders where total > :total", "bindings": { "total": 15 }, "output": "gzip" }),
    )
    .await?;

    assert_eq!(
        (output["tables"].as_str(), output["rows"].as_u64()),
        (Some("query"), Some(2)),
        "{output}"
    );

    let path = archive(&root, &output);
    let mut csv = String::new();

    flate2::read::GzDecoder::new(std::fs::File::open(&path)?).read_to_string(&mut csv)?;

    assert!(path.to_string_lossy().ends_with(".csv.gz"));
    assert_eq!(csv, "id,total\n2,20.0\n3,30.0\n");

    let empty = call(
        &mut tools,
        json!({ "query": "select id from orders where total > 100", "bindings": {} }),
    )
    .await?;

    assert_eq!(
        empty,
        json!({ "success": false, "error": "Nothing to export: the query returns no row." })
    );

    Ok(())
}

#[laravel::test]
async fn an_export_refuses_what_the_agent_may_not_reach(_app: Application) -> laravel::Result<()> {
    let (config, root) = shop_config().await?;
    let mut tools = toolbox(config, &root, 7).await?;
    let error = async |tools: &mut Toolbox, arguments: Value| -> laravel::Result<String> {
        let output = call(tools, arguments).await?;

        assert_eq!(output["success"], false, "{output}");

        Ok(output["error"].as_str().unwrap_or_default().to_owned())
    };

    assert!(
        error(
            &mut tools,
            json!({ "onlyTables": [{ "table": "notes", "schema": true, "data": true }] })
        )
        .await?
        .contains("notes")
    );
    assert!(
        error(&mut tools, json!({ "query": "select * from notes", "bindings": {} }))
            .await?
            .contains("notes")
    );
    assert!(
        error(
            &mut tools,
            json!({ "onlyTables": [{ "table": "invoices", "schema": true, "data": true }] })
        )
        .await?
        .starts_with("These tables do not exist in the database: invoices.")
    );
    assert_eq!(
        error(
            &mut tools,
            json!({ "onlyTables": [{ "table": "orders", "schema": false, "data": false }] })
        )
        .await?,
        "Nothing to export: each requested table excludes both its schema and its data."
    );
    assert!(
        error(
            &mut tools,
            json!({ "query": "select 1", "bindings": {}, "format": "sql" })
        )
        .await?
        .contains("only be exported as CSV")
    );
    assert!(
        !root.join(".opendb").exists(),
        "a failed export leaves no folder behind"
    );

    Ok(())
}

#[laravel::test]
async fn the_archive_of_a_call_is_downloaded_from_the_exports_of_the_user(app: Application) -> laravel::Result<()> {
    let (config, root) = shop_config().await?;
    let user = User::factory().root().create().await?;
    let mut tools = toolbox(config.clone(), &root, user.id).await?;
    let output = tools
        .call("ExportDatabase", &json!({ "format": "sql", "output": "none" }))
        .await;
    let path = serde_json::from_str::<Value>(&output)?["path"]
        .as_str()
        .unwrap()
        .to_owned();
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: config.project_id,
        title: Some("Export".to_string()),
    })
    .await?;
    let part = |id: &str, output: String| {
        MessagePart::Tool(ToolPart {
            kind: "tool-ExportDatabase".to_owned(),
            tool_call_id: id.to_owned(),
            state: ToolState::OutputAvailable,
            input: json!({}),
            output: Some(output),
            error_text: None,
            approval: None,
        })
    };

    // A path saved with the call can't lead out of the exports folder: only its name is kept.
    std::fs::write(root.join("secret.sql"), "secret")?;

    create!(ConversationMessage {
        conversation_id: conversation.id,
        role: Role::Assistant,
        parts: JsonColumn(vec![
            part("call-export", output),
            part(
                "call-escape",
                json!({ "success": true, "path": "../../../../secret.sql" }).to_string()
            ),
        ]),
    })
    .await?;

    let download = |call: &str| format!("/conversations/{}/tool-calls/{call}/artifact/download", conversation.id);
    let response = app.get(download("call-export")).acting_as(&user).await;

    response.assert_ok();
    assert_eq!(response.text(), std::fs::read_to_string(root.join(&path))?);
    assert!(
        response
            .header("content-disposition")
            .is_some_and(|value| value.contains("attachment"))
    );

    app.get(download("call-escape"))
        .acting_as(&user)
        .await
        .assert_not_found();
    app.get(download("call-export"))
        .acting_as(&User::factory().root().create().await?)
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

/// Customers and their orders, with the types, keys, checks and computed columns each engine has its own way.
fn shop_statements(driver: Driver) -> &'static str {
    match driver {
        Driver::Pgsql => {
            "create type mood as enum ('happy', 'sad');
            create table customers (id serial primary key, email varchar(80) not null unique, mood mood, \
            joined_at timestamptz, active boolean, data jsonb, photo bytea);
            create table orders (id int generated by default as identity primary key, \
            customer_id int not null references customers (id) on delete cascade, \
            total numeric(8, 2) check (total >= 0), doubled numeric generated always as (total * 2) stored);
            create index orders_total on orders (total);
            insert into customers (email, mood, joined_at, active, data, photo) values \
            ('ada@example.com', 'happy', '2026-01-02 03:04:05+02', true, '{\"a\": \"it''s a \\\\ b\"}', '\\x00ff'), \
            ('alan@example.com', null, null, false, null, null);
            insert into orders (customer_id, total) values (1, 10.5), (2, 20);"
        }
        _ => {
            "create table customers (id int auto_increment primary key, email varchar(80) not null unique, \
            mood enum('happy', 'sad'), joined_at timestamp null, active boolean, data json, photo blob);
            create table orders (id int auto_increment primary key, customer_id int not null, total decimal(8, 2), \
            doubled decimal(10, 2) generated always as (total * 2) stored, index orders_total (total), \
            foreign key (customer_id) references customers (id) on delete cascade);
            insert into customers (email, mood, joined_at, active, data, photo) values \
            ('ada@example.com', 'happy', '2026-01-02 01:04:05', true, '{\"a\": \"it''s a \\\\\\\\ b\"}', x'00ff'), \
            ('alan@example.com', null, null, false, null, null);
            insert into orders (customer_id, total) values (1, 10.5), (2, 20);"
        }
    }
}

/// What the database holds, in a single text that two copies of it share.
async fn summary(database: &mut Database) -> laravel::Result<String> {
    let queries: [&str; 3] = match database {
        Database::Postgres(_) => [
            "select string_agg(concat_ws('|', id, email, mood, joined_at at time zone 'UTC', active, data, \
             encode(photo, 'hex')), ';' order by id) from customers",
            "select string_agg(concat_ws('|', id, customer_id, total, doubled), ';' order by id) from orders",
            "select count(*)::text from pg_indexes where indexname = 'orders_total'",
        ],
        _ => [
            "select cast(group_concat(concat_ws('|', id, email, mood, joined_at, active, data, hex(photo)) \
             order by id separator ';') as char) from customers",
            "select cast(group_concat(concat_ws('|', id, customer_id, total, doubled) order by id separator ';') \
             as char) from orders",
            "select cast(count(*) as char) from information_schema.statistics where table_schema = database() \
             and index_name = 'orders_total'",
        ],
    };
    let mut texts = Vec::new();

    for query in queries {
        let text: Option<String> = match database {
            Database::Postgres(connection) => sqlx::query_scalar(query).fetch_one(&mut *connection).await?,
            Database::Mysql { connection, .. } => sqlx::query_scalar(query).fetch_one(&mut *connection).await?,
            Database::Sqlite(_) => unreachable!(),
        };

        texts.push(text.unwrap_or_default());
    }

    Ok(texts.join("\n"))
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers of the tests"]
async fn a_dump_of_every_engine_loads_back_into_it(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let root = std::env::temp_dir().join(format!("opendb-work-{}", laravel::str::ulid()));

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_export_{}", laravel::str::ulid().to_string().to_lowercase());
        let settings = server(driver, &name);
        let copy_settings = server(driver, &format!("{name}_copy"));

        app::cloning::connection::create_database(&settings, &tunnels).await?;
        app::cloning::connection::create_database(&copy_settings, &tunnels).await?;

        let mut database = Database::open(&settings, &tunnels, false).await?;

        database.execute(shop_statements(driver)).await?;

        let config = create!(DriverConfig::factory() {
            driver_id: driver,
            host: settings.host.clone(),
            port: settings.port.clone(),
            username: settings.username.clone(),
            password: settings.password.clone(),
            database: name.clone(),
        })
        .await?;
        let mut tools = toolbox(config, &root, 1).await?;
        let output = call(&mut tools, json!({ "format": "sql", "output": "gzip" })).await?;

        tools.close().await;

        assert_eq!(output["success"], true, "{driver:?}: {output}");

        let mut dump = String::new();

        flate2::read::GzDecoder::new(std::fs::File::open(archive(&root, &output))?).read_to_string(&mut dump)?;

        let mut copy = Database::open(&copy_settings, &tunnels, false).await?;

        if let Err(error) = copy.execute(&dump).await {
            panic!("{driver:?}: {error}\n{dump}");
        }

        assert_eq!(
            summary(&mut copy).await?,
            summary(&mut database).await?,
            "{driver:?}\n{dump}"
        );
        assert!(
            summary(&mut copy).await?.ends_with("\n1"),
            "{driver:?}: the index is made"
        );

        // The numbering goes on after the rows, and the foreign keys are there.
        copy.execute("insert into orders (customer_id, total) values (2, 5)")
            .await?;
        copy.execute("delete from customers where id = 1").await?;

        let orders = summary(&mut copy).await?;

        assert!(
            orders.contains("\n2|2|20.00|40.00;3|2|5.00|10.00\n"),
            "{driver:?}: {orders}"
        );

        database.close().await;
        copy.close().await;

        let mut server = Database::open(
            &ConnectionSettings {
                database: if driver == Driver::Pgsql { "postgres" } else { "mysql" }.to_owned(),
                ..settings.clone()
            },
            &tunnels,
            false,
        )
        .await?;
        let family = app::cloning::schema::Family::of(driver);

        for database in [&name, &copy_settings.database] {
            server
                .execute(&format!(
                    "drop database {}",
                    app::cloning::connection::quote(family, database)
                ))
                .await?;
        }

        server.close().await;
    }

    Ok(())
}
