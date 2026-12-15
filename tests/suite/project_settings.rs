use app::models::{Driver, DriverConfig, Project, User};
use app::ssh::{SshAuth, SshSettings};
use laravel::model::create;
use laravel::testing::prelude::*;

/// A project on a MySQL server that does not answer, its password and the password of its SSH server saved.
async fn project_behind_ssh() -> laravel::Result<DriverConfig> {
    create!(DriverConfig::factory() {
        port: "1",
        ssh: (SshSettings {
            host: "127.0.0.1".to_owned(),
            port: Some(1),
            user: "opendb".to_owned(),
            auth: SshAuth::Password,
            id_file: None,
            passphrase: None,
            password: Some("tunnel-secret".to_owned()),
        }),
    })
    .await
}

#[laravel::test]
async fn the_information_of_a_project_is_changed(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let project = Project::factory().create().await?;
    let other = Project::factory().create().await?;
    let folder = std::env::temp_dir().to_string_lossy().into_owned();
    let url = format!("/projects/{}/settings/info", project.id);

    app.put(&url)
        .acting_as(&user)
        .json(json!({ "name": other.name, "description": "Les ventes", "path": "/missing/folder" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["name", "path"]);

    app.put(&url)
        .acting_as(&user)
        .json(json!({ "name": project.name, "description": "Les ventes", "path": folder }))
        .await
        .assert_ok()
        .assert_json_path("message", "projects.messages.info_saved");

    let project = Project::query().find_or_fail(project.id).await?;

    assert_eq!(project.description.as_deref(), Some("Les ventes"));
    assert_eq!(project.path, folder);

    Ok(())
}

#[laravel::test]
async fn the_page_of_a_project_has_its_tunnel_without_its_secrets(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = project_behind_ssh().await?;

    app.get(format!("/{}", config.project_id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_inertia()
        .scope("project.driver_config", |connection| {
            connection
                .missing("password")
                .scope("ssh", |ssh| {
                    ssh.equals("host", "127.0.0.1")
                        .equals("auth", "password")
                        .missing("password")
                        .missing("passphrase")
                        .etc()
                })
                .etc()
        });

    Ok(())
}

#[laravel::test]
async fn an_empty_password_keeps_the_saved_one_only_for_the_same_server(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = project_behind_ssh().await?;
    let project_id = config.project_id.to_string();
    let connection = |host: &str, ssh_host: &str| {
        json!({
            "driver_id": "mysql", "host": host, "port": "1", "username": "root", "password": "",
            "database": "other", "from_id": project_id,
            "ssh": { "host": ssh_host, "port": "1", "user": "opendb", "auth": "password", "password": "" },
        })
    };

    // The same servers: the saved secrets are taken, and the connection is tried.
    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(connection("127.0.0.1", "127.0.0.1"))
        .await
        .assert_ok()
        .assert_json_path("success", false);

    // Another server would receive the saved password: it must be typed again.
    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(connection("db.example.com", "127.0.0.1"))
        .await
        .assert_unprocessable()
        .assert_invalid(&["password"]);

    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(connection("127.0.0.1", "jump.example.com"))
        .await
        .assert_unprocessable()
        .assert_invalid(&["ssh.password"]);

    // Without a saved connection to keep, a server needs its password.
    app.post("/helpers/test-connection")
        .acting_as(&user)
        .json(json!({ "driver_id": "mysql", "host": "127.0.0.1", "port": "1", "username": "root", "database": "x" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["password"]);

    Ok(())
}

#[laravel::test]
async fn the_connection_of_a_project_is_saved_once_its_database_answers(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = project_behind_ssh().await?;
    let url = format!("/projects/{}/settings/database", config.project_id);
    let database = std::env::temp_dir().join(format!("settings-{}.sqlite", config.project_id));

    std::fs::write(&database, b"")?;

    app.put(&url)
        .acting_as(&user)
        .json(json!({
            "driver_id": "mysql", "host": "127.0.0.1", "port": "1", "username": "root", "password": "",
            "database": "other", "from_id": config.project_id.to_string(),
        }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["password"]);

    app.put(&url)
        .acting_as(&user)
        .json(json!({
            "driver_id": "mysql", "host": "127.0.0.1", "port": "1", "username": "root", "password": "secret",
            "database": "other",
        }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["connectionFailed"]);

    app.put(&url)
        .acting_as(&user)
        .json(json!({
            "driver_id": "sqlite", "database": database.to_string_lossy(), "from_id": config.project_id.to_string(),
        }))
        .await
        .assert_ok()
        .assert_json_path("message", "projects.settings.database.saved");

    let settings = DriverConfig::query().find_or_fail(config.id).await?.settings();

    assert_eq!(settings.driver, Driver::Sqlite);
    assert_eq!(settings.database, database.to_string_lossy());
    assert!(settings.password.is_none() && settings.ssh.is_none());

    std::fs::remove_file(database)?;

    Ok(())
}

#[laravel::test]
async fn the_tables_kept_from_the_agent_are_saved(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;

    app.put(format!("/projects/{}/settings/agent-tables", config.project_id))
        .acting_as(&user)
        .json(json!({ "agentDisabled": ["users", "secrets"] }))
        .await
        .assert_ok()
        .assert_json_path("message", "projects.messages.agent_tables_saved");

    let config = DriverConfig::query().find_or_fail(config.id).await?;

    assert_eq!(
        config.disabled_tables.as_deref().cloned(),
        Some(vec!["users".to_owned(), "secrets".to_owned()])
    );

    Ok(())
}

/// A text of the console, in the language of the system.
fn text(key: &str, replacements: &[(&str, &str)]) -> String {
    app::lang::Locale::of_system().message(key, replacements)
}

#[laravel::test]
async fn a_project_is_set_up_and_deleted_from_the_terminal(app: Application) -> laravel::Result<()> {
    use app::models::MemoryEntry;

    let user = User::factory().root().create().await?;
    let config = project_behind_ssh().await?;
    let project = Project::query().find_or_fail(config.project_id).await?;
    let menu = text("projects.settings.description", &[("project", &project.name)]);
    let database = std::env::temp_dir().join(format!("console-settings-{}.sqlite", project.id));

    std::fs::write(&database, b"")?;

    app.command_args(["project:settings", &project.key(), "--name", &user.name])
        .expects_password(text("login.password", &[]), "password")
        // A folder that does not exist is refused, as on the page.
        .expects_choice(&menu, String::from("info"))
        .expects_question(text("projects.form.name", &[]), &project.name)
        .expects_question(text("projects.form.description", &[]), "Les ventes")
        .expects_question(text("console.project_settings.path", &[]), "/missing/folder")
        .expects_choice(&menu, String::from("connection"))
        .expects_confirmation(text("projects.settings.database.change_title", &[]), true)
        .expects_choice(text("console.project_settings.connection.driver", &[]), Driver::Sqlite)
        .expects_question(
            text("console.project_settings.connection.sqlite_file", &[]),
            database.to_string_lossy(),
        )
        .expects_confirmation(text("projects.form.create_database", &[]), false)
        .expects_choice(&menu, String::from("read_only"))
        .expects_choice(&menu, String::from("memory"))
        .expects_choice(text("projects.settings.memory.title", &[]), String::from("add"))
        .expects_question(
            text("console.project_settings.memory.note", &[]),
            "Les montants sont en centimes.",
        )
        .expects_choice(text("projects.settings.memory.title", &[]), String::from("back"))
        // The name must be typed again to delete the project.
        .expects_choice(&menu, String::from("deletion"))
        .expects_question(text("projects.delete.name_label", &[]), "another")
        .expects_choice(&menu, String::from("deletion"))
        .expects_question(text("projects.delete.name_label", &[]), &project.name)
        .await
        .assert_successful()
        .assert_error_output_contains(&text("requests.writable_directory", &[]))
        .assert_error_output_contains(&text("projects.settings.database.saved", &[]))
        .assert_error_output_contains(&text("projects.read_only.enabled", &[]))
        .assert_error_output_contains(&text("projects.messages.memory_saved", &[]))
        .assert_error_output_contains(&text("requests.project_deletion.in", &[]))
        .assert_error_output_contains(&text("projects.deleted", &[("project", &project.name)]));

    assert!(Project::find(project.id).await?.is_none());
    assert!(MemoryEntry::notes(project.id).await?.is_empty());

    std::fs::remove_file(database)?;

    Ok(())
}

#[laravel::test]
async fn an_archived_conversation_is_restored_from_the_terminal(app: Application) -> laravel::Result<()> {
    use app::models::Conversation;

    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let project = Project::query().find_or_fail(config.project_id).await?;
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: "Ventes de mars",
        is_archived: true,
    })
    .await?;
    let menu = text("projects.settings.description", &[("project", &project.name)]);
    let archives = text("projects.settings.nav.archives", &[]);

    app.command_args(["project:settings", &project.name, "--name", &user.name])
        .expects_password(text("login.password", &[]), "password")
        .expects_choice(&menu, String::from("archives"))
        .expects_choice(&archives, String::from("restore"))
        .expects_choice(
            text("console.project_settings.archives.restore", &[]),
            conversation.id.to_string(),
        )
        .expects_choice(&archives, String::from("back"))
        .expects_choice(&menu, String::from("back"))
        .await
        .assert_successful()
        .assert_output_contains("Ventes de mars");

    assert!(!Conversation::find_or_fail(conversation.id).await?.is_archived);

    Ok(())
}
