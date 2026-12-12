use app::models::{DriverConfig, Project, User};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};

#[laravel::test]
async fn every_project_is_listed_the_latest_first_without_the_drafts(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let older = create!(Project::factory() {
        created_at: Timestamp::now() - 48.hours(),
    })
    .await?;
    let newer = DriverConfig::factory().create().await?;
    Project::factory().draft().create().await?;
    Project::factory().count(4).create().await?;

    let response = app.get("/projects").acting_as(&user).await;

    response
        .assert_ok()
        .assert_json_count_at("data", 6)
        .assert_json_path("data.5.id", older.id.to_string())
        .assert_json_path("data.5.driver_config", serde_json::Value::Null);

    let newest = Project::query().find_or_fail(newer.project_id).await?;
    response.assert_json_fragment(json!({ "id": newest.id.to_string(), "name": newest.name }));

    Ok(())
}

#[laravel::test]
async fn the_connection_is_listed_without_its_secrets(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    DriverConfig::factory().create().await?;

    app.get("/projects")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("data.0.driver_config.driver.icon", "/assets/images/mysql.png")
        .assert_json_missing_path("data.0.driver_config.password")
        .assert_json_missing_path("data.0.driver_config.ssh");

    Ok(())
}

#[laravel::test]
async fn a_guest_cannot_list_the_projects(app: Application) -> laravel::Result<()> {
    app.get("/projects").await.assert_redirect_to("/login");

    Ok(())
}
