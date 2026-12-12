use std::path::PathBuf;

use app::models::{Driver, DriverConfig, User};
use laravel::config::database::ConnectionConfig;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;
use laravel::db::{self, DatabaseManager};
use laravel::model::create;
use laravel::testing::prelude::*;

/// A SQLite database with a table of three columns and one of two.
async fn shop_database() -> laravel::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let database = laravel::resolve::<DatabaseManager>().await?;
    let shop = database.connect(ConnectionConfig::sqlite(
        SqliteConnectOptions::new().filename(&path).create_if_missing(true),
    ))?;

    db::query!(
        shop,
        "create table products (id integer primary key, name text, price real)"
    )
    .statement()
    .await?;
    db::query!(shop, "create table secrets (id integer primary key, token text)")
        .statement()
        .await?;
    shop.close().await;

    Ok(path)
}

#[laravel::test]
async fn the_tables_are_listed_with_those_kept_from_the_agent(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let database = shop_database().await?;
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

    app.get(format!("/projects/{}/settings/agent-tables", config.project_id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({
            "data": [
                { "name": "products", "columns": 3, "agentAccessEnabled": true, "cloningIncludingEnabled": true },
                { "name": "secrets", "columns": 2, "agentAccessEnabled": false, "cloningIncludingEnabled": false },
            ]
        }));

    Ok(())
}

#[laravel::test]
async fn an_unreachable_database_is_an_error_of_the_connection(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = create!(DriverConfig::factory() { port: "1" }).await?;

    app.get(format!("/projects/{}/settings/agent-tables", config.project_id))
        .acting_as(&user)
        .header("accept", "application/json")
        .await
        .assert_unprocessable()
        .assert_invalid(&["connection"]);

    Ok(())
}
