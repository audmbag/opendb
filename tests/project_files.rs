use std::fs;

use app::models::{DriverConfig, Project, User};
use laravel::model::update;
use laravel::testing::prelude::*;

/// A working folder with a `.gitignore`, hidden entries and the folders of dependencies.
fn working_folder() -> String {
    let root = std::env::temp_dir().join(format!("opendb-project-{}", laravel::str::ulid()));

    for folder in [
        "src/models",
        "node_modules/react",
        "vendor/laravel",
        ".git",
        "storage/logs",
    ] {
        fs::create_dir_all(root.join(folder)).expect("the temporary folder is writable");
    }

    for (file, content) in [
        (".gitignore", "/storage/logs\n*.log\n"),
        (".env", "APP_KEY=secret"),
        ("README.md", ""),
        ("debug.log", ""),
        ("src/main.rs", ""),
        ("src/models/user.rs", ""),
        ("storage/logs/app.txt", ""),
        ("node_modules/react/index.js", ""),
        ("vendor/laravel/app.php", ""),
    ] {
        fs::write(root.join(file), content).expect("the temporary folder is writable");
    }

    root.to_string_lossy().into_owned()
}

#[laravel::test]
async fn the_mentions_offer_the_files_git_does_not_ignore(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let mut project = Project::find_or_fail(config.project_id).await?;
    update!(project { path: working_folder() }).await?;

    app.get(format!("/{}/files", project.id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!([
            "README.md",
            "src/",
            "src/main.rs",
            "src/models/",
            "src/models/user.rs",
            "storage/",
        ]));

    Ok(())
}

#[laravel::test]
async fn a_working_folder_gone_lists_nothing(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let mut project = Project::find_or_fail(config.project_id).await?;
    update!(project {
        path: "/nowhere/opendb-missing-folder".to_string()
    })
    .await?;

    app.get(format!("/{}/files", project.id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!([]));

    Ok(())
}
