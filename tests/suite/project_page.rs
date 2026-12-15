use app::models::{Driver, DriverConfig, Project, ProjectStatus, User};
use app::privileges::{self, Grantee, Privilege};
use laravel::model::{create, update};
use laravel::process;
use laravel::testing::prelude::*;
use serde_json::json;

#[laravel::test]
async fn the_page_of_a_project_shows_its_connection_without_its_secrets(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;

    app.get(format!("/{}", config.project_id))
        .acting_as(&user)
        .await
        .assert_inertia()
        .component("projects/conversation/home")
        .scope("project", |project| {
            project
                .equals("id", config.project_id.to_string())
                .scope("driver_config", |connection| {
                    connection
                        .equals("host", "127.0.0.1")
                        .equals("port", "3306")
                        .equals("username", "root")
                        .equals("database", "opendb")
                        .equals("connection_string", "mysql://root:[password]@127.0.0.1:3306/opendb")
                        .equals("driver.name", "MySQL")
                        .missing("password")
                        .missing("ssh")
                        .etc()
                })
                .etc()
        });

    Ok(())
}

#[laravel::test]
async fn the_address_of_the_database_is_shown_only_to_who_manages_the_project(app: Application) -> laravel::Result<()> {
    let config = DriverConfig::factory().create().await?;
    let project = Project::find_or_fail(config.project_id).await?;
    let reader = User::factory().create().await?;

    privileges::grant(
        None,
        &Grantee::User(reader.clone()),
        &[Privilege::Select],
        Some(&project),
        None,
        false,
    )
    .await
    .map_err(|error| laravel::Error::msg(format!("{error:?}")))?;

    app.get(format!("/{}", config.project_id))
        .acting_as(&reader)
        .await
        .assert_inertia()
        .scope("project.driver_config", |connection| {
            connection
                .equals("host", json!(null))
                .equals("port", json!(null))
                .equals("username", json!(null))
                .equals("database", "opendb")
                .missing("connection_string")
                .missing("ssh")
                .etc()
        });
    app.get("/")
        .acting_as(&reader)
        .await
        .assert_inertia()
        .load_deferred_props()
        .await
        .first("recentProjects", |project| {
            project
                .scope("driver_config", |connection| {
                    connection.missing("connection_string").etc()
                })
                .etc()
        });

    Ok(())
}

#[laravel::test]
async fn a_draft_or_an_unknown_project_has_no_page(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let draft = Project::factory().draft().create().await?;

    app.get(format!("/{}", draft.id))
        .acting_as(&user)
        .await
        .assert_not_found();
    app.get(format!("/{}", laravel::str::ulid()))
        .acting_as(&user)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn a_draft_whose_connection_is_saved_answers_none_of_its_routes(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let mut draft = Project::find_or_fail(config.project_id).await?;
    update!(draft {
        status: ProjectStatus::Draft
    })
    .await?;

    app.get(format!("/{}/schema/database", draft.id))
        .acting_as(&user)
        .await
        .assert_not_found();
    app.get(format!("/{}/tables/orders/rows", draft.id))
        .acting_as(&user)
        .await
        .assert_not_found();
    app.post(format!("/{}/database/query", draft.id))
        .json(json!({ "query": "select 1" }))
        .acting_as(&user)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn leaving_a_project_goes_back_to_the_list_of_the_projects(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let project = Project::factory().create().await?;

    app.post(format!("/{}/disconnect", project.id))
        .acting_as(&user)
        .await
        .assert_redirect_to("/");

    Ok(())
}

#[laravel::test]
async fn leaving_a_project_stops_the_runs_of_the_editor_it_names(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;

    // The database of the factory cannot be reached: the runs end on their own, and the user still leaves.
    app.post(format!("/{}/disconnect", config.project_id))
        .acting_as(&user)
        .json(json!({ "runs": ["2f1e0c6a-7d1b-4f0e-9b3a-1c2d3e4f5a6b"] }))
        .await
        .assert_redirect_to("/");

    let runs: Vec<String> = (0..51).map(|run| format!("run-{run}")).collect();

    app.post(format!("/{}/disconnect", config.project_id))
        .acting_as(&user)
        .json(json!({ "runs": runs }))
        .await
        .assert_unprocessable();

    Ok(())
}

#[laravel::test]
async fn the_saved_connection_is_tested_on_the_server(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let file = std::env::temp_dir().join(format!(
        "saved_{}.sqlite",
        laravel::str::ulid().to_string().to_lowercase()
    ));

    std::fs::write(&file, b"")?;

    let config = create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: file.to_string_lossy().into_owned(),
    })
    .await?;

    app.post(format!("/projects/{}/test-connection", config.project_id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("success", true)
        .assert_json_path("message", "projects.messages.connected");

    std::fs::remove_file(&file)?;

    app.post(format!("/projects/{}/test-connection", config.project_id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("success", false);

    Ok(())
}

#[laravel::test]
async fn the_folder_of_the_project_opens_in_the_file_explorer(app: Application) -> laravel::Result<()> {
    let processes = process::fake();
    let user = User::factory().root().create().await?;
    let folder = std::env::temp_dir().canonicalize()?;
    let project = create!(Project::factory() {
        path: folder.to_string_lossy().into_owned(),
    })
    .await?;

    app.post(format!("/projects/{}/open-folder", project.id))
        .acting_as(&user)
        .await
        .assert_no_content();

    processes.assert_ran(&format!("xdg-open {}", folder.display()));

    let missing = create!(Project::factory() { path: "/no/such/folder" }).await?;

    app.post(format!("/projects/{}/open-folder", missing.id))
        .acting_as(&user)
        .header("accept", "application/json")
        .await
        .assert_unprocessable()
        .assert_invalid(&["folder"]);

    Ok(())
}
