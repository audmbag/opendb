use std::io::Write;
use std::path::PathBuf;

use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, Project, User};
use app::privileges::{self, Grantee, Privilege};
use app::ssh::Tunnels;
use flate2::Compression;
use flate2::write::GzEncoder;
use laravel::db::sqlx;
use laravel::http::client::Attachment;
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

/// A SQLite shop: two customers, their email unique.
async fn shop_database() -> laravel::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let mut shop = Database::open(&sqlite(&path.to_string_lossy()), &tunnels, true).await?;

    for statement in [
        "create table customers (id integer primary key, email varchar(80) not null unique, name text)",
        "insert into customers (id, email, name) values (1, 'ada@example.com', 'Ada'), (2, 'alan@example.com', 'Alan')",
    ] {
        shop.execute(statement).await?;
    }

    shop.close().await;

    Ok(path)
}

/// The shop of its owner, who holds every privilege on it, and alice, who holds none yet.
struct Shop {
    project: Project,
    database: String,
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

        Ok(Self {
            project,
            database,
            owner,
            alice,
        })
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

    /// The rows the query reads, each as its values joined by `|`, NULL written `-`.
    async fn read(&self, sql: &str) -> laravel::Result<Vec<String>> {
        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", self.database)).await?;
        let rows: Vec<Vec<Option<String>>> = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_all(&pool)
            .await?
            .iter()
            .map(|row| {
                use laravel::db::sqlx::Row;

                (0..row.len())
                    .map(|index| {
                        row.try_get::<Option<String>, _>(index)
                            .or_else(|_| {
                                row.try_get::<Option<i64>, _>(index)
                                    .map(|value| value.map(|value| value.to_string()))
                            })
                            .unwrap_or(None)
                    })
                    .collect()
            })
            .collect();

        pool.close().await;

        Ok(rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|value| value.unwrap_or_else(|| "-".to_owned()))
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect())
    }
}

fn gzipped(text: &str) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());

    encoder.write_all(text.as_bytes()).expect("compressed");
    encoder.finish().expect("compressed")
}

#[laravel::test]
async fn a_typed_script_runs_in_one_transaction_or_not_at_all(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    app.post(shop.url("/import"))
        .acting_as(&shop.owner)
        .form([
            (
                "sql",
                "BEGIN TRANSACTION;\ncreate table notes (id integer primary key, body text);\n\
                 insert into notes (body) values ('a; b'), ('c');\nCOMMIT;",
            ),
            ("mode", "transaction"),
        ])
        .await
        .assert_ok()
        .assert_json(json!({
            "data": { "statements": 4, "executed": 2, "skipped": 2, "failed": 0, "failures": [], "kept": true },
        }));

    assert_eq!(shop.read("select body from notes order by id").await?, ["a; b", "c"]);

    app.post(shop.url("/import"))
        .acting_as(&shop.owner)
        .form([
            (
                "sql",
                "insert into notes (body) values ('d');\ninsert into missing values (1);\nselect 1;",
            ),
            ("mode", "transaction"),
        ])
        .await
        .assert_ok()
        .assert_json(json!({
            "data": {
                "statements": 3,
                "executed": 1,
                "failed": 1,
                "failures": [{ "index": 2, "statement": "insert into missing values (1)" }],
                "kept": false,
            },
        }));

    assert_eq!(shop.read("select count(*) from notes").await?, ["2"]);

    Ok(())
}

#[laravel::test]
async fn a_script_stops_at_its_first_failure_or_goes_on(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let script = "insert into customers (email) values ('grace@example.com');\n\
                  insert into customers (email) values ('ada@example.com');\n\
                  insert into customers (email) values ('linus@example.com');";

    app.post(shop.url("/import"))
        .acting_as(&shop.owner)
        .form([("sql", script), ("mode", "stop")])
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "executed": 1, "failed": 1, "kept": true } }));

    assert_eq!(shop.read("select count(*) from customers").await?, ["3"]);

    let script = script.replace("grace", "barbara");

    app.post(shop.url("/import"))
        .acting_as(&shop.owner)
        .form([("sql", script.as_str()), ("mode", "continue")])
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "executed": 2, "failed": 1, "kept": true } }));

    assert_eq!(shop.read("select count(*) from customers").await?, ["5"]);

    Ok(())
}

#[laravel::test]
async fn a_script_is_read_from_a_compressed_file(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    app.post(shop.url("/import"))
        .acting_as(&shop.owner)
        .attach(
            "file",
            Attachment::from_data(
                gzipped("\u{FEFF}update customers set name = 'Lovelace' where id = 1;"),
                "dump.sql.gz",
            ),
        )
        .form([("mode", "stop")])
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "executed": 1, "failed": 0 } }));

    assert_eq!(
        shop.read("select name from customers where id = 1").await?,
        ["Lovelace"]
    );

    app.post(shop.url("/import"))
        .acting_as(&shop.owner)
        .header("accept", "application/json")
        .form([("sql", "-- nothing but a comment"), ("mode", "stop")])
        .await
        .assert_unprocessable()
        .assert_json_path(
            "errors.sql.0",
            json!({ "key": "imports.errors.empty_script" }).to_string(),
        );

    Ok(())
}

#[laravel::test]
async fn a_script_file_read_in_pieces_runs_each_statement_once(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    // More than 2 MB, read in pieces of 1 MB: a value, its quotes and its accented letters are cut between two pieces.
    let inserts: String = (0..600)
        .map(|index| format!("insert into notes (body) values ('{index};''{}');\n", "é".repeat(1000)))
        .collect();
    let script = |failing: &str| {
        format!("create table notes (id integer primary key, body text);\n{inserts}{failing}select 1;\nselect 2;")
    };

    app.post(shop.url("/import"))
        .acting_as(&shop.owner)
        .attach(
            "file",
            Attachment::from_data(
                gzipped(&script("insert into customers (email) values ('ada@example.com');\n")),
                "notes.sql.gz",
            ),
        )
        .form([("mode", "transaction")])
        .await
        .assert_ok()
        .assert_json(json!({
            "data": { "statements": 604, "executed": 601, "failed": 1, "kept": false }
        }));

    assert!(shop.read("select count(*) from notes").await.is_err());

    app.post(shop.url("/import"))
        .acting_as(&shop.owner)
        .attach("file", Attachment::from_data(script("").into_bytes(), "notes.sql"))
        .form([("mode", "transaction")])
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "statements": 603, "executed": 603, "failed": 0 } }));

    assert_eq!(
        shop.read("select count(*), count(distinct body), max(length(body)) from notes")
            .await?,
        [format!("600|600|{}", "599;'".len() + 1000)]
    );

    Ok(())
}

#[laravel::test]
async fn the_lines_of_a_csv_file_go_to_the_columns_they_are_mapped_to(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let csv = "Name;Email;Age\n\"Hopper; Grace\";grace@example.com;85\n;linus@example.com;54\n";

    app.post(shop.url("/tables/customers/import"))
        .acting_as(&shop.owner)
        .attach("file", Attachment::from_data(csv.as_bytes().to_vec(), "people.csv"))
        .form([
            ("mapping[0]", "name"),
            ("mapping[1]", "email"),
            ("mapping[2]", ""),
            ("delimiter", ";"),
            ("header", "1"),
            ("emptyAsNull", "1"),
            ("replace", "0"),
        ])
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "inserted": 2, "deleted": 0 } }));

    assert_eq!(
        shop.read("select name, email from customers where id > 2 order by id")
            .await?,
        ["Hopper; Grace|grace@example.com", "-|linus@example.com"]
    );

    // A compressed file sends no mapping: its columns go to the columns of the same names.
    app.post(shop.url("/tables/customers/import"))
        .acting_as(&shop.owner)
        .attach(
            "file",
            Attachment::from_data(gzipped("EMAIL,name\nada@example.org,Ada\n"), "people.csv.gz"),
        )
        .form([("delimiter", ","), ("header", "1"), ("replace", "1")])
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "inserted": 1, "deleted": 4 } }));

    assert_eq!(
        shop.read("select name, email from customers").await?,
        ["Ada|ada@example.org"]
    );

    // A file of several batches of lines: each line is added once.
    let lines: String = std::iter::once("email\n".to_owned())
        .chain((0..1_234).map(|index| format!("person{index}@example.org\n")))
        .collect();

    app.post(shop.url("/tables/customers/import"))
        .acting_as(&shop.owner)
        .attach("file", Attachment::from_data(gzipped(&lines), "many.csv.gz"))
        .form([("delimiter", ","), ("header", "1"), ("replace", "1")])
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "inserted": 1_234, "deleted": 1 } }));

    assert_eq!(
        shop.read("select count(distinct email), min(email) from customers")
            .await?,
        ["1234|person0@example.org"]
    );

    Ok(())
}

#[laravel::test]
async fn a_refused_line_undoes_the_whole_import(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let csv = "grace@example.com\nada@example.com\n";

    app.post(shop.url("/tables/customers/import"))
        .acting_as(&shop.owner)
        .attach("file", Attachment::from_data(csv.as_bytes().to_vec(), "emails.csv"))
        .header("accept", "application/json")
        .form([("mapping[0]", "email"), ("delimiter", ","), ("header", "0")])
        .await
        .assert_unprocessable()
        .assert_see("imports.errors.rows_refused");

    assert_eq!(shop.read("select count(*) from customers").await?, ["2"]);

    app.post(shop.url("/tables/customers/import"))
        .acting_as(&shop.owner)
        .attach("file", Attachment::from_data(csv.as_bytes().to_vec(), "emails.csv"))
        .header("accept", "application/json")
        .form([
            ("mapping[0]", "email"),
            ("mapping[1]", "age"),
            ("delimiter", ","),
            ("header", "0"),
        ])
        .await
        .assert_unprocessable()
        .assert_json_path(
            "errors.mapping.0",
            json!({ "key": "imports.errors.unknown_columns", "params": { "columns": "age" } }).to_string(),
        );

    Ok(())
}

#[laravel::test]
async fn an_import_needs_the_privileges_of_what_it_does(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(
        &[Privilege::Select, Privilege::Import, Privilege::Insert],
        Some("customers"),
    )
    .await?;

    app.post(shop.url("/tables/customers/import"))
        .acting_as(&shop.alice)
        .attach(
            "file",
            Attachment::from_data(b"linus@example.com\n".to_vec(), "emails.csv"),
        )
        .form([
            ("mapping[0]", "email"),
            ("delimiter", ","),
            ("header", "0"),
            ("replace", "1"),
        ])
        .await
        .assert_forbidden();

    app.post(shop.url("/tables/customers/import"))
        .acting_as(&shop.alice)
        .attach(
            "file",
            Attachment::from_data(b"linus@example.com\n".to_vec(), "emails.csv"),
        )
        .form([("mapping[0]", "email"), ("delimiter", ","), ("header", "0")])
        .await
        .assert_ok();

    // A script needs IMPORT on the whole project.
    app.post(shop.url("/import"))
        .acting_as(&shop.alice)
        .form([
            ("sql", "insert into customers (email) values ('x@example.com')"),
            ("mode", "stop"),
        ])
        .await
        .assert_forbidden();

    // Each of its statements needs its own privilege.
    shop.grant(&[Privilege::Import], None).await?;

    app.post(shop.url("/import"))
        .acting_as(&shop.alice)
        .form([
            (
                "sql",
                "insert into customers (email) values ('x@example.com');\ndelete from customers;",
            ),
            ("mode", "continue"),
        ])
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "executed": 1, "failed": 1, "failures": [{ "index": 2 }] } }));

    assert_eq!(shop.read("select count(*) from customers").await?, ["4"]);

    Ok(())
}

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
async fn every_engine_takes_the_typed_values_of_a_csv_file_and_a_script(app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let owner = User::factory().root().create().await?;

    for driver in [Driver::Mysql, Driver::Mariadb, Driver::Pgsql] {
        let name = format!("opendb_import_{}", laravel::str::ulid().to_string().to_lowercase());
        let settings = server(driver, &name);

        app::cloning::connection::create_database(&settings, &tunnels).await?;

        let mut database = Database::open(&settings, &tunnels, false).await?;
        let id = match driver {
            Driver::Pgsql => "id serial primary key",
            _ => "id integer auto_increment primary key",
        };

        database
            .execute(&format!(
                "create table people ({id}, name varchar(40), age integer, born date, active boolean, \
                 score decimal(5, 2))"
            ))
            .await?;

        let config = create!(DriverConfig::factory() {
            driver_id: driver,
            host: settings.host.clone(),
            port: settings.port.clone(),
            username: settings.username.clone(),
            password: settings.password.clone(),
            database: name.clone(),
        })
        .await?;
        let url = |path: &str| format!("/{}{path}", config.project_id);

        app.post(url("/tables/people/import"))
            .acting_as(&owner)
            .attach(
                "file",
                Attachment::from_data(
                    b"name,age,born,active,score\nAda,36,1815-12-10,1,12.50\nAlan,,,0,\n".to_vec(),
                    "people.csv",
                ),
            )
            .form([("delimiter", ","), ("header", "1"), ("emptyAsNull", "1")])
            .await
            .assert_ok()
            .assert_json(json!({ "data": { "inserted": 2 } }));

        app.post(url("/import"))
            .acting_as(&owner)
            .form([
                (
                    "sql",
                    "START TRANSACTION;\ninsert into people (name, age) values ('Grace; Hopper', 85);\nCOMMIT;",
                ),
                ("mode", "transaction"),
            ])
            .await
            .assert_ok()
            .assert_json(json!({ "data": { "executed": 1, "skipped": 2, "kept": true } }));

        let rows = app
            .get(url("/tables/people/export?format=json"))
            .acting_as(&owner)
            .await
            .json();

        assert_eq!(rows[0]["name"], "Ada", "{driver:?}: {rows}");
        assert_eq!(rows[0]["age"], 36, "{driver:?}: {rows}");
        assert_eq!(rows[0]["born"], "1815-12-10", "{driver:?}: {rows}");
        assert_eq!(rows[1]["age"], json!(null), "{driver:?}: {rows}");
        assert_eq!(rows[2]["name"], "Grace; Hopper", "{driver:?}: {rows}");

        database.close().await;

        let mut server = Database::open(
            &ConnectionSettings {
                database: if driver == Driver::Pgsql { "postgres" } else { "mysql" }.to_owned(),
                ..settings.clone()
            },
            &tunnels,
            false,
        )
        .await?;

        server.execute(&format!("drop database {name}")).await?;
        server.close().await;
    }

    Ok(())
}
