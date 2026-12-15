use std::path::PathBuf;

use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, User};
use app::ssh::Tunnels;
use laravel::model::create;
use laravel::testing::prelude::*;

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
        "create index orders_total_index on orders (total)",
        "insert into customers (id, email, name) values (1, 'ada@example.com', 'Ada'), (2, 'alan@example.com', 'Alan'), \
         (3, 'grace@example.com', 'Grace')",
        "insert into orders (id, customer_id, total, note) values (1, 1, 10.5, '50% off'), (2, 1, 20, null), \
         (3, 2, 30, 'gift'), (4, 3, 40, '50 boxes'), (5, 3, 5, null)",
    ] {
        shop.execute(statement).await?;
    }

    shop.close().await;

    Ok(path)
}

async fn shop_config() -> laravel::Result<DriverConfig> {
    let database = shop_database().await?;

    create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: database.to_string_lossy().into_owned(),
        disabled_tables: vec!["customers".to_owned()],
    })
    .await
}

#[laravel::test]
async fn the_page_lists_the_tables_and_opens_one(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;

    app.get(format!("/{}/tables/orders", config.project_id))
        .acting_as(&user)
        .await
        .assert_inertia()
        .component("projects/tables/index")
        .equals("table", "orders")
        .equals("connectionError", json!(null))
        .equals("tables.0.name", "customers")
        .equals("tables.0.agentAccessEnabled", false)
        .equals("tables.1.name", "orders")
        .equals("tables.1.columns", 4)
        .equals("tables.1.foreignKeys", 1)
        .equals("structure.primaryKey", json!(["id"]))
        .equals(
            "structure.columns.1.references",
            json!({ "table": "customers", "column": "id" }),
        )
        .equals("structure.columns.2.kind", "decimal")
        .etc();

    app.get(format!("/{}/tables/customers/structure", config.project_id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({
            "data": {
                "columns": [
                    { "name": "id", "kind": "integer", "primary": true },
                    { "name": "email", "kind": "string", "max_length": 80, "unique": true, "nullable": false },
                ],
                "incomingReferences": [{ "table": "orders", "columns": ["customer_id"], "references_columns": ["id"] }],
            }
        }));

    app.get(format!("/{}/tables/missing", config.project_id))
        .acting_as(&user)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn the_rows_are_filtered_sorted_and_read_one_page_at_a_time(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let rows = format!("/{}/tables/orders/rows", config.project_id);

    app.get(format!(
        "{rows}?filters%5B0%5D%5Bcolumn%5D=total&filters%5B0%5D%5Boperator%5D=%3E&filters%5B0%5D%5Bvalue%5D=15\
         &sorts%5B0%5D%5Bcolumn%5D=total&sorts%5B0%5D%5Bdirection%5D=desc"
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json(json!({
        "data": {
            "rows": [{ "id": 4, "total": 40.0 }, { "id": 3, "total": 30.0 }, { "id": 2, "total": 20.0, "note": null }],
            "page": 1,
            "perPage": 100,
            "hasMore": false,
            "sql": "select * from \"orders\" where \"total\" > 15 order by \"total\" desc limit 100 offset 0",
        }
    }))
    .assert_json_count_at("data.rows", 3);

    // A searched percent sign is no wildcard.
    app.get(format!(
        "{rows}?filters%5B0%5D%5Bcolumn%5D=note&filters%5B0%5D%5Boperator%5D=contains&filters%5B0%5D%5Bvalue%5D=50%25"
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json(json!({ "data": { "rows": [{ "id": 1, "note": "50% off" }] } }))
    .assert_json_count_at("data.rows", 1);

    app.get(format!("{rows}?perPage=50&page=1"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "rows": [{ "id": 1 }], "perPage": 50, "hasMore": false } }));

    app.get(format!(
        "/{}/tables/orders/count?filters%5B0%5D%5Bcolumn%5D=note&filters%5B0%5D%5Boperator%5D=is_null",
        config.project_id
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json(json!({ "data": { "total": 2, "estimated": false } }));

    Ok(())
}

#[laravel::test]
async fn a_column_the_table_does_not_have_is_refused(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;

    app.get(format!(
        "/{}/tables/orders/rows?sorts%5B0%5D%5Bcolumn%5D=password",
        config.project_id
    ))
    .acting_as(&user)
    .header("accept", "application/json")
    .await
    .assert_unprocessable()
    .assert_invalid(&["query"]);

    app.get(format!(
        "/{}/tables/orders/rows?filters%5B0%5D%5Bcolumn%5D=note&filters%5B0%5D%5Boperator%5D=%3D",
        config.project_id
    ))
    .acting_as(&user)
    .header("accept", "application/json")
    .await
    .assert_unprocessable()
    .assert_invalid(&["filters.0.value"]);

    Ok(())
}

#[laravel::test]
async fn a_row_comes_with_its_relations(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;

    app.get(format!(
        "/{}/tables/customers/record?key=%7B%22id%22%3A1%7D",
        config.project_id
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json(json!({
        "data": {
            "table": "customers",
            "primaryKey": ["id"],
            "values": { "id": 1, "email": "ada@example.com" },
            "outgoing": [],
            "incoming": [{ "table": "orders", "columns": ["customer_id"], "key": { "customer_id": 1 }, "count": 2 }],
        }
    }));

    app.get(format!(
        "/{}/tables/orders/record?key=%7B%22id%22%3A%224%22%7D",
        config.project_id
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json(json!({
        "data": { "outgoing": [{ "columns": ["customer_id"], "table": "customers", "key": { "id": 3 } }] }
    }));

    app.get(format!(
        "/{}/tables/orders/record?key=%7B%22id%22%3A9%7D",
        config.project_id
    ))
    .acting_as(&user)
    .header("accept", "application/json")
    .await
    .assert_unprocessable()
    .assert_invalid(&["key"]);

    Ok(())
}

#[laravel::test]
async fn the_definition_of_a_table_is_the_one_of_its_database(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;

    app.get(format!("/{}/tables/orders/definition", config.project_id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path_where("data.sql", |sql: String| {
            sql.starts_with("CREATE TABLE orders (id integer primary key")
                && sql.ends_with("CREATE INDEX orders_total_index on orders (total);")
        });

    Ok(())
}

/// The PostgreSQL server of the cloning tests: `docker run` of PostgreSQL 16 on 55432, its password `secret`.
fn postgres(database: &str) -> ConnectionSettings {
    ConnectionSettings {
        driver: Driver::Pgsql,
        host: Some("127.0.0.1".to_owned()),
        port: Some("55432".to_owned()),
        username: Some("postgres".to_owned()),
        password: Some("secret".to_owned()),
        database: database.to_owned(),
        ssh: None,
        trusted_host_key: None,
    }
}

#[laravel::test]
#[ignore = "needs the PostgreSQL server described above `postgres`"]
async fn postgres_compares_each_value_with_the_type_of_its_column(app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let name = format!("tables_{}", laravel::str::ulid().to_string().to_lowercase());
    let mut server = Database::open(&postgres("postgres"), &tunnels, false).await?;

    server.execute(&format!("create database {name}")).await?;
    server.close().await;

    let checked = async {
        let mut shop = Database::open(&postgres(&name), &tunnels, false).await?;

        shop.execute(
            "create type mood as enum ('happy', 'sad'); \
             create table customers (id bigserial primary key, code char(4), mood mood, \
             balance numeric(10, 2), born_at timestamptz, photo bytea); \
             insert into customers (code, mood, balance, born_at, photo) values \
             ('AB', 'happy', 1.25, '2020-01-02 03:04:05+00', '\\x89504e47'), ('ABCD', 'sad', 7, null, null);",
        )
        .await?;
        shop.close().await;

        let user = User::factory().root().create().await?;
        let config = create!(DriverConfig::factory() {
            driver_id: Driver::Pgsql,
            host: "127.0.0.1",
            port: "55432",
            username: "postgres",
            password: "secret",
            database: name.clone(),
        })
        .await?;
        let rows = format!("/{}/tables/customers/rows", config.project_id);
        let filter = |column: &str, operator: &str, value: &str| {
            format!(
                "{rows}?filters%5B0%5D%5Bcolumn%5D={column}&filters%5B0%5D%5Boperator%5D={operator}\
                 &filters%5B0%5D%5Bvalue%5D={value}"
            )
        };

        app.get(filter("balance", "%3D", "1.25"))
            .acting_as(&user)
            .await
            .assert_ok()
            .assert_json(json!({
                "data": {
                    "rows": [{
                        "id": 1,
                        "code": "AB",
                        "mood": "happy",
                        "balance": "1.25",
                        "born_at": "2020-01-02 03:04:05+00",
                        "photo": "0x89504E47",
                    }],
                }
            }))
            .assert_json_count_at("data.rows", 1);

        // Neither cut to the four characters of the column, nor rounded to its two decimals.
        app.get(filter("code", "%3D", "ABCDE"))
            .acting_as(&user)
            .await
            .assert_ok()
            .assert_json_count_at("data.rows", 0);
        app.get(filter("balance", "%3D", "1.254"))
            .acting_as(&user)
            .await
            .assert_ok()
            .assert_json_count_at("data.rows", 0);

        app.get(filter("mood", "in", "sad,%20angry"))
            .acting_as(&user)
            .header("accept", "application/json")
            .await
            .assert_unprocessable()
            .assert_invalid(&["query"]);
        app.get(filter("mood", "in", "sad"))
            .acting_as(&user)
            .await
            .assert_ok()
            .assert_json(json!({ "data": { "rows": [{ "id": 2 }] } }));
        app.get(filter("born_at", "contains", "2020-01"))
            .acting_as(&user)
            .await
            .assert_ok()
            .assert_json(json!({ "data": { "rows": [{ "id": 1 }] } }))
            .assert_json_count_at("data.rows", 1);

        app.get(format!("/{}/tables/customers/definition", config.project_id))
            .acting_as(&user)
            .await
            .assert_ok()
            .assert_json_path_where("data.sql", |sql: String| {
                sql.starts_with("CREATE TABLE \"customers\" (\n    \"id\" bigint")
            });

        Ok::<_, laravel::Error>(())
    }
    .await;

    let mut server = Database::open(&postgres("postgres"), &tunnels, false).await?;

    server.execute(&format!("drop database {name} with (force)")).await?;
    server.close().await;

    checked
}

#[laravel::test]
async fn the_changes_of_the_grid_are_previewed_then_applied_together(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let tables = format!("/{}/tables", config.project_id);
    let changes = json!({ "changes": [
        { "type": "update", "key": { "id": 3 }, "values": { "note": "", "total": "35.5" } },
        { "type": "insert", "values": { "customer_id": "2", "total": 12, "note": "l'hiver" } },
        { "type": "delete", "key": { "id": 5 } },
    ] });

    app.post(format!("{tables}/orders/changes/preview"))
        .acting_as(&user)
        .json(changes.clone())
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "statements": [
            "UPDATE \"orders\" SET \"note\" = '', \"total\" = '35.5' WHERE \"id\" = 3;",
            "INSERT INTO \"orders\" (\"customer_id\", \"total\", \"note\") VALUES (2, '12', 'l''hiver');",
            "DELETE FROM \"orders\" WHERE \"id\" = 5;",
        ] } }));

    app.post(format!("{tables}/orders/changes"))
        .acting_as(&user)
        .json(changes)
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "inserted": 1, "updated": 1, "deleted": 1 } }));

    app.get(format!("{tables}/orders/rows"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "rows": [
            { "id": 1 }, { "id": 2 }, { "id": 3, "total": 35.5, "note": "" }, { "id": 4 },
            { "id": 6, "customer_id": 2, "total": 12.0, "note": "l'hiver" },
        ] } }))
        .assert_json_count_at("data.rows", 5);

    Ok(())
}

#[laravel::test]
async fn a_refused_change_cancels_them_all(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let tables = format!("/{}/tables", config.project_id);

    // Each refused value is shown on its cell, and nothing is written.
    app.post(format!("{tables}/customers/changes"))
        .acting_as(&user)
        .header("accept", "application/json")
        .json(json!({ "changes": [
            { "type": "update", "key": { "id": 1 }, "values": { "email": "alan@example.com" } },
            { "type": "update", "key": { "id": 2 }, "values": { "email": "alan@example.com", "name": "Alan T." } },
            { "type": "update", "key": { "id": 2 }, "values": { "id": 9 } },
            { "type": "insert", "values": { "name": "Linus" } },
            { "type": "delete", "key": { "email": "ada@example.com" } },
        ] }))
        .await
        .assert_unprocessable()
        .assert_invalid(&[
            "changes.0.values.email",
            "changes.2.values.id",
            "changes.3.values.email",
            "changes.4",
        ])
        .assert_valid(&["changes.1.values.email"]);

    app.post(format!("{tables}/orders/changes"))
        .acting_as(&user)
        .header("accept", "application/json")
        .json(json!({ "changes": [
            { "type": "update", "key": { "id": 1 }, "values": { "customer_id": 99 } },
            { "type": "update", "key": { "id": 2 }, "values": { "total": "lots" } },
        ] }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["changes.0.values.customer_id", "changes.1.values.total"]);

    // A row deleted meanwhile cancels the changes applied before it.
    app.post(format!("{tables}/orders/changes"))
        .acting_as(&user)
        .header("accept", "application/json")
        .json(json!({ "changes": [
            { "type": "update", "key": { "id": 1 }, "values": { "note": "changed" } },
            { "type": "delete", "key": { "id": 42 } },
        ] }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["changes.1"]);

    app.get(format!("{tables}/orders/rows"))
        .acting_as(&user)
        .await
        .assert_json(json!({ "data": { "rows": [{ "id": 1, "note": "50% off" }] } }));

    app.post(format!("{tables}/orders/changes"))
        .acting_as(&user)
        .header("accept", "application/json")
        .json(json!({ "changes": [] }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["changes"]);

    Ok(())
}

#[laravel::test]
async fn a_row_is_added_from_the_form_of_the_table(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = shop_config().await?;
    let records = format!("/{}/tables/customers/records", config.project_id);

    app.post(&records)
        .acting_as(&user)
        .json(json!({ "email": "linus@example.com", "name": "" }))
        .await
        .assert_ok()
        .assert_json(json!({ "data": { "values": { "id": 4, "email": "linus@example.com", "name": null } } }));

    app.post(&records)
        .acting_as(&user)
        .header("accept", "application/json")
        .json(json!({ "email": "linus@example.com" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["email"]);

    Ok(())
}
