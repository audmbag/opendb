use app::models::User;
use laravel::hash;
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_account_is_renamed_and_its_password_changed(app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { password: "password" }).await?;

    app.put("/settings/account")
        .acting_as(&user)
        .json(json!({
            "name": "ada",
            "current_password": "password",
            "password": "a new password",
            "password_confirmation": "a new password",
        }))
        .await
        .assert_ok()
        .assert_json_path("message", "settings.messages.account_saved");

    let user = User::query().find_or_fail(user.id).await?;

    assert_eq!(user.name, "ada");
    assert!(hash::check("a new password", &user.password).await);

    Ok(())
}

#[laravel::test]
async fn the_account_is_renamed_without_touching_its_password(app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { password: "password" }).await?;

    app.put("/settings/account")
        .acting_as(&user)
        .json(json!({ "name": "ada", "current_password": "", "password": "", "password_confirmation": "" }))
        .await
        .assert_ok();

    let user = User::query().find_or_fail(user.id).await?;

    assert_eq!(user.name, "ada");
    assert!(hash::check("password", &user.password).await);

    Ok(())
}

#[laravel::test]
async fn a_new_password_needs_the_current_one_and_its_confirmation(app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { password: "password" }).await?;
    let taken = User::factory().create().await?;

    app.put("/settings/account")
        .acting_as(&user)
        .json(json!({
            "name": taken.name,
            "current_password": "",
            "password": "short",
            "password_confirmation": "other",
        }))
        .await
        .assert_status(422)
        .assert_invalid_messages(&[
            ("name", "validation.unique"),
            (
                "current_password",
                r#"{"key":"validation.required_with","params":{"values":{"key":"attributes.new_password"}}}"#,
            ),
            ("password", r#"{"key":"validation.min.string","params":{"min":"8"}}"#),
            ("password", "validation.confirmed"),
        ]);

    app.put("/settings/account")
        .acting_as(&user)
        .json(json!({
            "name": "x".repeat(51),
            "current_password": "wrong",
            "password": "a new password",
            "password_confirmation": "a new password",
        }))
        .await
        .assert_status(422)
        .assert_invalid_messages(&[
            ("name", r#"{"key":"validation.max.string","params":{"max":"50"}}"#),
            ("current_password", "validation.current_password"),
        ]);

    // An accented character takes two bytes: 40 of them pass the length of bcrypt.
    let long = "é".repeat(40);

    app.put("/settings/account")
        .acting_as(&user)
        .json(json!({
            "name": user.name,
            "current_password": "password",
            "password": long,
            "password_confirmation": long,
        }))
        .await
        .assert_status(422)
        .assert_invalid_messages(&[("password", "validation.password_bytes")]);

    let unchanged = User::query().find_or_fail(user.id).await?;

    assert_eq!(unchanged.name, user.name);
    assert!(hash::check("password", &unchanged.password).await);

    Ok(())
}

#[laravel::test]
async fn the_pages_know_whether_the_account_keeps_the_default_password(app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { password: User::DEFAULT_PASSWORD }).await?;

    let response = app
        .post("/login")
        .form([("name", user.name.as_str()), ("password", User::DEFAULT_PASSWORD)])
        .await;

    app.get("/")
        .with_cookies_from(&response)
        .await
        .assert_inertia()
        .equals("auth.defaultPassword", true);

    let changed = app
        .put("/settings/account")
        .with_cookies_from(&response)
        .json(json!({
            "name": user.name,
            "current_password": User::DEFAULT_PASSWORD,
            "password": "a new password",
            "password_confirmation": "a new password",
        }))
        .await;

    changed.assert_ok();

    app.get("/")
        .with_cookies_from(&changed)
        .await
        .assert_inertia()
        .equals("auth.defaultPassword", false);

    Ok(())
}

#[laravel::test]
async fn the_about_section_describes_the_application(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/settings/about")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("data.version", env!("CARGO_PKG_VERSION"))
        .assert_json_path("data.laravelVersion", laravel::VERSION)
        .assert_json_path_where("data.rustVersion", |version: String| !version.is_empty())
        .assert_json_path_where("data.dataDirectory", |path: String| path.ends_with("storage/app"));

    Ok(())
}

#[laravel::test]
async fn the_agent_settings_are_saved_and_shared_with_every_page(app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { settings: Some(json!({ "export": { "format": "csv" } })) }).await?;

    app.get("/")
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("auth.user.settings.agent.accessMode", "read-only")
        .equals("auth.user.settings.agent.maxSteps", 15)
        .equals("auth.user.settings.agent.maxRows", 200)
        .equals("auth.user.settings.agent.schemaApplyMode", "draft");

    app.put("/settings/agent")
        .acting_as(&user)
        .json(json!({ "accessMode": "read-only", "effort": "high", "maxSteps": 30, "maxRows": 500, "schemaApplyMode": "always" }))
        .await
        .assert_unprocessable();

    app.put("/settings/agent")
        .acting_as(&user)
        .json(json!({ "accessMode": "read-write", "effort": "high", "maxSteps": 30, "maxRows": 500, "schemaApplyMode": "additions" }))
        .await
        .assert_ok()
        .assert_json_path("message", "settings.messages.agent_saved");

    let user = User::query().find_or_fail(user.id).await?;
    let saved = user.settings.clone().unwrap_or_default();

    assert_eq!(
        saved["agent"],
        json!({ "accessMode": "read-write", "effort": "high", "maxSteps": 30, "maxRows": 500, "schemaApplyMode": "additions" })
    );
    assert_eq!(saved["export"]["format"], "csv");

    app.get("/")
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("auth.user.settings.agent.effort", "high")
        .equals("auth.user.settings.agent.maxRows", 500);

    Ok(())
}

#[laravel::test]
async fn the_limits_of_the_agent_stay_in_their_range(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.put("/settings/agent")
        .acting_as(&user)
        .json(json!({ "accessMode": "read-only", "effort": "default", "maxSteps": 2, "maxRows": 5000 }))
        .await
        .assert_status(422)
        .assert_invalid_messages(&[
            (
                "maxSteps",
                r#"{"key":"validation.between.numeric","params":{"min":3,"max":50}}"#,
            ),
            (
                "maxRows",
                r#"{"key":"validation.between.numeric","params":{"min":10,"max":1000}}"#,
            ),
        ]);

    assert_eq!(User::query().find_or_fail(user.id).await?.settings, None);

    Ok(())
}

/// A text of the console, in the language of the system.
fn text(key: &str) -> String {
    app::lang::Locale::of_system().message(key, &[])
}

#[laravel::test]
async fn the_settings_are_changed_from_the_terminal_with_the_rules_of_the_pages(
    app: Application,
) -> laravel::Result<()> {
    use app::ai::instructions::AccessMode;
    use app::ai::settings::{AgentSettings, SchemaApplyMode};
    use app::ai::target::Effort;

    let user = create!(User::factory() { name: "ada", password: "password" }).await?;
    let locale = app::lang::Locale::of_system();
    let menu = text("settings.title");
    let agent = |command: laravel::testing::TestCommand, rows: &str| {
        command
            .expects_choice(&menu, String::from("agent"))
            .expects_choice(text("settings.agent.access_mode"), AccessMode::ReadWrite)
            .expects_choice(text("settings.agent.effort"), Effort::High)
            .expects_choice(text("settings.agent.schema_apply_mode"), SchemaApplyMode::Auto)
            .expects_question(text("settings.agent.max_steps"), "12")
            .expects_question(text("settings.agent.max_rows"), rows)
    };
    let command = app
        .command_args(["settings", "--name", "ada"])
        .expects_password(text("login.password"), "password");
    // Too many rows are refused as on the page, then the settings are saved; a wrong current password is refused.
    let command = agent(agent(command, "5000"), "500")
        .expects_choice(&menu, String::from("account"))
        .expects_question(text("settings.account.username"), "ada")
        .expects_confirmation(text("console.settings.account.change_password"), true)
        .expects_password(text("settings.account.current_password"), "wrong")
        .expects_password(text("settings.account.new_password"), "un-secret-solide")
        .expects_password(text("settings.account.password_confirmation"), "un-secret-solide")
        .expects_choice(&menu, String::from("back"));

    command
        .await
        .assert_successful()
        .assert_error_output_contains(&locale.validation_message(
            "maxRows",
            r#"{"key":"validation.between.numeric","params":{"min":10,"max":1000}}"#,
            Some("attributes.max_rows"),
        ))
        .assert_error_output_contains(&text("settings.messages.agent_saved"))
        .assert_error_output_contains(&locale.validation_message(
            "current_password",
            "validation.current_password",
            Some("attributes.current_password"),
        ));

    let user = User::find_or_fail(user.id).await?;
    let saved = AgentSettings::of(&user);

    assert_eq!(saved.access_mode, AccessMode::ReadWrite);
    assert_eq!((saved.max_steps, saved.max_rows), (12, 500));
    assert!(hash::check("password", &user.password).await);

    Ok(())
}

#[laravel::test]
async fn the_mail_server_and_its_recipients_are_set_from_the_terminal(app: Application) -> laravel::Result<()> {
    use app::models::{MailRecipient, MailSetting};

    let user = create!(User::factory() { name: "ada", password: "password" }).await?;
    let mail = text("settings.nav.mail");
    let recipients = text("settings.mail.recipients");

    app.command_args(["settings", "--name", "ada"])
        .expects_password(text("login.password"), "password")
        .expects_choice(text("settings.title"), String::from("mail"))
        .expects_choice(&mail, String::from("configure"))
        .expects_choice(text("settings.mail.encryption"), String::from("tls"))
        .expects_question(text("settings.mail.host"), "smtp.example.com")
        .expects_question(text("settings.mail.port"), "2525")
        .expects_question(text("settings.mail.username"), "")
        .expects_password(text("settings.mail.password"), "")
        .expects_question(text("settings.mail.from_address"), "bot@example.com")
        .expects_question(text("settings.mail.from_name"), "")
        .expects_choice(&mail, String::from("recipients"))
        .expects_choice(&recipients, String::from("add"))
        .expects_question(text("console.settings.mail.email"), "Ada@Example.com")
        .expects_question(text("console.settings.mail.name"), "Ada")
        .expects_choice(&recipients, String::from("add"))
        .expects_question(text("console.settings.mail.email"), "not-an-address")
        .expects_question(text("console.settings.mail.name"), "")
        .expects_choice(&recipients, String::from("back"))
        .expects_choice(&mail, String::from("back"))
        .expects_choice(text("settings.title"), String::from("back"))
        .await
        .assert_successful()
        .assert_output_contains("smtp.example.com")
        .assert_error_output_contains(&text("mail.messages.smtp_saved"));

    let server = MailSetting::of(user.id).await?.expect("the server is saved");

    assert_eq!(server.port, 2525);
    assert_eq!(server.from_address, "bot@example.com");
    assert_eq!(MailRecipient::of_user(user.id).await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn the_models_offered_in_the_chat_are_chosen_from_the_terminal(app: Application) -> laravel::Result<()> {
    use app::models::{AiModel, Provider};

    let root = User::query().filter(User::is_root.eq(true)).first_or_fail().await?;
    let mut root = root;

    laravel::model::update!(root { password: "password" }).await?;

    let mut mistral = Provider::find("mistral".to_string())
        .await?
        .expect("Mistral is installed");
    let model = |id: &str, active| AiModel {
        id: id.to_string(),
        label: id.to_string(),
        context_window: None,
        modalities: Vec::new(),
        active,
    };

    laravel::model::update!(mistral {
        api_key: Some("sk-test".to_string()),
        models: Some(laravel::db::Json(vec![
            model("mistral-large", true),
            model("mistral-small", false)
        ])),
    })
    .await?;

    app.command_args(["settings", "--name", &root.name])
        .expects_password(text("login.password"), "password")
        .expects_choice(text("settings.title"), String::from("providers"))
        .expects_choice(text("settings.models.providers"), String::from("mistral"))
        .expects_choice(&mistral.label, String::from("models"))
        .expects_multiselect(text("settings.providers.models"), [String::from("mistral-small")])
        .expects_choice(&mistral.label, String::from("back"))
        .expects_choice(text("settings.models.providers"), String::from("back"))
        .expects_choice(text("settings.title"), String::from("back"))
        .await
        .assert_successful();

    let active: Vec<String> = Provider::active_models()
        .await?
        .into_iter()
        .map(|model| model.id)
        .collect();

    assert_eq!(active, ["mistral-small"]);

    Ok(())
}
