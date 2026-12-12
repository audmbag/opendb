use app::models::{DriverConfig, Project, User};
use laravel::testing::prelude::*;

#[laravel::test]
async fn a_new_installation_has_no_project(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.get("/")
        .acting_as(&user)
        .await
        .assert_inertia()
        .component("home")
        .equals("projectCount", 0)
        .has_count("recentProjects", 0);

    Ok(())
}

#[laravel::test]
async fn drafts_are_left_out(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    Project::factory().draft().create().await?;

    app.get("/")
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("projectCount", 0);

    Ok(())
}

#[laravel::test]
async fn the_four_latest_projects_load_after_the_page(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    DriverConfig::factory().count(5).create().await?;

    let response = app.get("/").acting_as(&user).await;
    let page = response.assert_inertia();

    page.equals("projectCount", 5).missing("recentProjects");
    page.load_deferred_props().await.has_count("recentProjects", 4);

    Ok(())
}

#[laravel::test]
async fn the_connection_is_shown_without_its_secrets(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    DriverConfig::factory().create().await?;

    let response = app.get("/").acting_as(&user).await;

    response
        .assert_inertia()
        .load_deferred_props()
        .await
        .first("recentProjects", |project| {
            project
                .scope("driver_config", |config| {
                    config
                        .equals("connection_string", "mysql://root:[password]@127.0.0.1:3306/opendb")
                        .equals("connection_location", "local")
                        .equals("driver.name", "MySQL")
                        .missing("password")
                        .missing("host")
                        .etc()
                })
                .etc()
        });

    Ok(())
}
