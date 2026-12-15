use app::models::User;
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn guests_are_sent_to_the_login_page(app: Application) {
    app.get("/").await.assert_redirect_to("/login");
}

#[laravel::test]
async fn the_login_page_renders(app: Application) {
    app.get("/login")
        .await
        .assert_ok()
        .assert_inertia()
        .component("auth/login");
}

#[laravel::test]
async fn a_new_installation_signs_in_with_the_default_root_account(app: Application) -> laravel::Result<()> {
    let root = User::first_where(User::name.eq(User::DEFAULT_NAME))
        .await?
        .expect("the migrations create the root account");

    assert!(root.is_root);

    let response = app
        .post("/login")
        .form([("name", User::DEFAULT_NAME), ("password", User::DEFAULT_PASSWORD)])
        .await;

    response.assert_redirect_to("/").assert_authenticated_as(&root);

    app.get("/")
        .with_cookies_from(&response)
        .await
        .assert_inertia()
        .flash("default_password", true);

    Ok(())
}

#[laravel::test]
async fn a_changed_password_is_not_flagged(app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { password: "changed" }).await?;

    let response = app
        .post("/login")
        .form([("name", user.name.as_str()), ("password", "changed")])
        .await;

    response.assert_authenticated_as(&user);

    app.get("/")
        .with_cookies_from(&response)
        .await
        .assert_inertia()
        .missing_flash("default_password");

    Ok(())
}

#[laravel::test]
async fn a_wrong_password_is_refused(app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { password: "password" }).await?;

    app.post("/login")
        .form([("name", user.name.as_str()), ("password", "wrong")])
        .await
        .assert_guest()
        .assert_invalid_messages(&[("failed", "auth.failed")]);

    Ok(())
}

#[laravel::test]
async fn the_name_and_the_password_are_required(app: Application) {
    app.post("/login")
        .form([("name", ""), ("password", "")])
        .await
        .assert_guest()
        .assert_invalid_messages(&[("name", "validation.required"), ("password", "validation.required")]);
}

#[laravel::test]
async fn a_signed_in_user_skips_the_login_page(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/login").acting_as(&user).await.assert_redirect_to("/");

    Ok(())
}

#[laravel::test]
async fn a_user_signs_out(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.post("/logout")
        .acting_as(&user)
        .await
        .assert_redirect_to("/login")
        .assert_guest();

    Ok(())
}
