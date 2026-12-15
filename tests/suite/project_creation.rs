use std::path::PathBuf;

use app::models::{DriverConfig, Project, ProjectStatus, User};
use laravel::db;
use laravel::testing::prelude::*;

/// An empty file is a valid SQLite database: enough to connect to.
fn sqlite_file() -> PathBuf {
    let path = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    std::fs::write(&path, b"").expect("the temporary folder is writable");

    path
}

fn temp_folder() -> String {
    std::env::temp_dir().to_string_lossy().into_owned()
}

#[laravel::test]
async fn the_form_lists_the_four_drivers(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.get("/helpers/database-ms")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_count_at("data", 4)
        .assert_json_path("data.2.name", "PostgreSQL");

    Ok(())
}

#[laravel::test]
async fn a_sqlite_file_answers_the_test(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let database = sqlite_file();

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(json!({ "driver_id": "sqlite", "database": database }))
        .await
        .assert_ok()
        .assert_json(json!({ "success": true, "message": "projects.messages.connected" }));

    Ok(())
}

#[laravel::test]
async fn an_unreachable_server_fails_the_test_with_its_reason(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(json!({
            "driver_id": "mysql", "host": "127.0.0.1", "port": "1",
            "username": "root", "password": "secret", "database": "opendb",
        }))
        .await
        .assert_ok()
        .assert_json_path("success", false)
        .assert_json_path_where("message", |message: String| !message.is_empty());

    Ok(())
}

#[laravel::test]
async fn a_server_needs_its_host_and_credentials(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(json!({ "driver_id": "pgsql", "database": "opendb" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["host", "port", "username", "password"]);

    Ok(())
}

#[laravel::test]
async fn a_missing_sqlite_file_is_refused(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(json!({ "driver_id": "sqlite", "database": "/nowhere/missing.sqlite" }))
        .await
        .assert_unprocessable()
        .assert_invalid_messages(&[("database", "requests.writable_file")]);

    Ok(())
}

#[laravel::test]
async fn the_project_needs_a_free_name_and_a_writable_folder(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let taken = Project::factory().create().await?;

    app.post("/projects/store-infos")
        .acting_as(&user)
        .json(json!({ "name": taken.name, "description": "Shop", "path": "/nowhere" }))
        .await
        .assert_unprocessable()
        .assert_invalid_messages(&[("name", "validation.unique"), ("path", "requests.writable_directory")]);

    Ok(())
}

#[laravel::test]
async fn a_project_is_created_step_by_step(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let database = sqlite_file();

    app.post("/projects/store-infos")
        .acting_as(&user)
        .json(json!({ "id": "", "name": "Shop", "description": "The shop", "path": temp_folder() }))
        .await
        .assert_ok()
        .assert_json(json!({ "name": "Shop", "status": "draft" }));

    let project = Project::query().first_or_fail().await?;
    assert_eq!(project.user_id, user.id);

    app.post(format!("/projects/{}/store-driver-config", project.id))
        .acting_as(&user)
        .json(json!({ "driver_id": "sqlite", "database": database }))
        .await
        .assert_ok()
        .assert_json_path("driverConfig.driver_id", "sqlite");

    app.get("/")
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("projectCount", 0);

    app.post(format!("/projects/{}/save-table-infos", project.id))
        .acting_as(&user)
        .json(json!({ "agentDisabled": ["secrets"] }))
        .await
        .assert_ok()
        .assert_json_path("status", "active");

    let config = DriverConfig::query().first_or_fail().await?;
    assert_eq!(config.disabled_tables.as_deref(), Some(&vec!["secrets".to_owned()]));
    assert_eq!(Project::query().first_or_fail().await?.status, ProjectStatus::Active);

    let stored: String = db::query!("SELECT database FROM driver_configs")
        .scalar()
        .await?
        .unwrap_or_default();
    assert_ne!(
        stored,
        database.to_string_lossy(),
        "the path of the database is encrypted"
    );

    app.get("/")
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("projectCount", 1);

    Ok(())
}

#[laravel::test]
async fn a_connection_that_fails_is_not_saved(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let project = Project::factory().draft().create().await?;

    app.post(format!("/projects/{}/store-driver-config", project.id))
        .acting_as(&user)
        .json(json!({
            "driver_id": "mysql", "host": "127.0.0.1", "port": "1",
            "username": "root", "password": "secret", "database": "opendb",
        }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["connectionFailed"]);

    assert_eq!(DriverConfig::query().count().await?, 0);

    Ok(())
}
