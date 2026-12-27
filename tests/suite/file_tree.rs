use std::fs;
use std::path::PathBuf;

use app::config::files::Files;
use app::models::User;
use laravel::Application;
use laravel::testing::prelude::*;

/// A home folder of its own: two projects whose names sort naturally, a hidden folder, a database and a note.
fn explorer() -> Application {
    let home = std::env::temp_dir().join(format!("opendb-home-{}", laravel::str::ulid()));

    for folder in ["projet10/shop", "projet2", ".cache"] {
        fs::create_dir_all(home.join(folder)).expect("the temporary folder is writable");
    }

    for file in ["base.SQLITE", "notes.txt", ".env", "projet10/shop/data.db"] {
        fs::write(home.join(file), b"").expect("the temporary folder is writable");
    }

    app::testing::configure()
        .with_env("OPENDB_FILES_ROOT", home.to_string_lossy().into_owned())
        .create()
}

fn home() -> PathBuf {
    laravel::config()
        .section::<Files>()
        .root()
        .expect("the tests set a root")
}

fn path(relative: &str) -> String {
    let home = home();
    let path = if relative.is_empty() { home } else { home.join(relative) };

    path.to_string_lossy().into_owned()
}

#[laravel::test(app = explorer)]
async fn the_home_folder_lists_its_folders_then_its_accepted_files(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/helpers/file-tree?targetFileExtensions=sqlite,db")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({
            "id": path(""),
            "type": "folder",
            "children": [
                { "id": path("projet2"), "name": "projet2", "type": "folder", "children": [] },
                { "id": path("projet10"), "name": "projet10", "type": "folder", "children": [] },
                { "id": path("base.SQLITE"), "name": "base.SQLITE", "type": "file" },
            ]
        }));

    Ok(())
}

#[laravel::test(app = explorer)]
async fn a_folder_picker_lists_only_folders_and_reveals_the_current_value(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get(format!(
        "/helpers/file-tree?onlyFolders=true&reveal={}",
        path("projet10/shop")
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_json_count_at("children", 2)
    .assert_json_path("children.1.children.0.id", path("projet10/shop"))
    .assert_json_count_at("children.1.children.0.children", 0);

    Ok(())
}

#[laravel::test(app = explorer)]
async fn a_folder_is_read_when_it_is_opened(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get(format!("/helpers/file-tree?path={}", path("projet10/shop")))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({
            "id": path("projet10/shop"),
            "name": "shop",
            "children": [{ "name": "data.db", "type": "file" }]
        }));

    Ok(())
}

#[laravel::test(app = explorer)]
async fn the_explorer_never_leaves_the_home_folder(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/helpers/file-tree?path=/etc")
        .acting_as(&user)
        .await
        .assert_forbidden();

    app.get(format!("/helpers/file-tree?path={}", path("projet2/../..")))
        .acting_as(&user)
        .await
        .assert_forbidden();

    app.get(format!("/helpers/file-tree?path={}", path("missing")))
        .acting_as(&user)
        .await
        .assert_not_found();

    Ok(())
}

#[cfg(unix)]
#[laravel::test(app = explorer)]
async fn a_folder_that_may_not_be_read_says_so(app: Application) -> laravel::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let user = User::factory().create().await?;
    let closed = home().join("projet2");

    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000))?;

    app.get(format!("/helpers/file-tree?path={}", path("projet2")))
        .acting_as(&user)
        .await
        .assert_forbidden()
        .assert_see("files.errors.access_denied");

    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755))?;

    Ok(())
}

#[laravel::test(app = explorer)]
async fn hidden_entries_are_shown_on_demand(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/helpers/file-tree?showHidden=true")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("children.0.name", ".cache")
        .assert_json_count_at("children", 6);

    Ok(())
}

#[cfg(unix)]
#[laravel::test(app = explorer)]
async fn links_are_followed_and_names_that_are_not_utf8_left_out(app: Application) -> laravel::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    let user = User::factory().create().await?;
    let home = home();
    let elsewhere = std::env::temp_dir().join(format!("opendb-elsewhere-{}", laravel::str::ulid()));

    fs::create_dir_all(elsewhere.join("bases"))?;
    fs::write(elsewhere.join("shop.sqlite"), b"")?;
    symlink(&elsewhere, home.join("linked"))?;
    symlink(elsewhere.join("shop.sqlite"), home.join("shop.sqlite"))?;
    symlink(elsewhere.join("missing.sqlite"), home.join("broken.sqlite"))?;
    fs::write(home.join(std::ffi::OsStr::from_bytes(b"caf\xe9.sqlite")), b"")?;

    app.get("/helpers/file-tree?targetFileExtensions=sqlite")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({
            "id": path(""),
            "type": "folder",
            "children": [
                { "id": path("linked"), "name": "linked", "type": "folder", "children": [] },
                { "id": path("projet2"), "name": "projet2", "type": "folder", "children": [] },
                { "id": path("projet10"), "name": "projet10", "type": "folder", "children": [] },
                { "id": path("base.SQLITE"), "name": "base.SQLITE", "type": "file" },
                { "id": path("shop.sqlite"), "name": "shop.sqlite", "type": "file" },
            ]
        }))
        .assert_json_count_at("children", 5);

    app.get(format!("/helpers/file-tree?path={}", path("linked")))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("children.0.name", "bases")
        .assert_json_path("children.1.name", "shop.sqlite")
        .assert_json_count_at("children", 2);

    Ok(())
}
