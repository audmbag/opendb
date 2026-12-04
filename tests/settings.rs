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
