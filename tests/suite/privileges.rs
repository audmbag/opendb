use std::path::PathBuf;

use app::cloning::connection::Database;
use app::lang::Locale;
use app::models::{AccessRole, ConnectionSettings, Conversation, Driver, DriverConfig, Project, User};
use app::privileges::{self, Grantee, Privilege, PrivilegeSet};
use app::ssh::Tunnels;
use laravel::model::create;
use laravel::testing::prelude::*;

/// A SQLite shop with its customers and three orders.
async fn shop_database() -> laravel::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let settings = ConnectionSettings {
        driver: Driver::Sqlite,
        host: None,
        port: None,
        username: None,
        password: None,
        database: path.to_string_lossy().into_owned(),
        ssh: None,
        trusted_host_key: None,
    };
    let mut shop = Database::open(&settings, &tunnels, true).await?;

    for statement in [
        "create table customers (id integer primary key, name text)",
        "create table orders (id integer primary key, total real not null)",
        "insert into customers (id, name) values (1, 'Ada')",
        "insert into orders (id, total) values (1, 10), (2, 20), (3, 30)",
    ] {
        shop.execute(statement).await?;
    }

    shop.close().await;

    Ok(path)
}

/// The shop of its owner, who holds every privilege on it, and alice, who holds none yet.
struct Shop {
    project: Project,
    owner: User,
    alice: User,
}

impl Shop {
    async fn open() -> laravel::Result<Self> {
        let database = shop_database().await?;
        let config = create!(DriverConfig::factory() {
            driver_id: Driver::Sqlite,
            host: None::<String>,
            port: None::<String>,
            username: None::<String>,
            password: None::<String>,
            database: database.to_string_lossy().into_owned(),
        })
        .await?;
        let project = Project::find_or_fail(config.project_id).await?;
        let owner = User::find_or_fail(project.user_id).await?;
        let alice = create!(User::factory() { name: "alice" }).await?;

        Ok(Self { project, owner, alice })
    }

    fn url(&self, path: &str) -> String {
        format!("/{}{path}", self.project.id)
    }

    /// Give alice the privileges on the table of the shop, or on the whole project without a table.
    async fn grant(&self, privileges: &[Privilege], table: Option<&str>) -> laravel::Result<()> {
        privileges::grant(
            None,
            &Grantee::User(self.alice.clone()),
            privileges,
            Some(&self.project),
            table,
            false,
        )
        .await
        .map_err(|error| laravel::Error::msg(format!("{error:?}")))
    }

    async fn orders(&self) -> laravel::Result<i64> {
        let config = DriverConfig::query()
            .filter(DriverConfig::project_id.eq(self.project.id))
            .first_or_fail()
            .await?;
        let tunnels = laravel::resolve::<Tunnels>().await?;
        let mut database = Database::open(&config.settings(), &tunnels, false).await?;
        let count = database.count("orders").await?;

        database.close().await;

        Ok(count)
    }
}

/// The root account the installation made.
async fn the_root() -> laravel::Result<User> {
    User::query().filter(User::is_root.eq(true)).first_or_fail().await
}

async fn admin() -> laravel::Result<User> {
    let admin = create!(User::factory() { name: "admin" }).await?;

    privileges::grant(
        None,
        &Grantee::User(admin.clone()),
        &[Privilege::CreateUser],
        None,
        None,
        false,
    )
    .await
    .map_err(|error| laravel::Error::msg(format!("{error:?}")))?;

    Ok(admin)
}

#[laravel::test]
async fn the_accounts_are_refused_without_create_user(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/users").acting_as(&user).await.assert_forbidden();
    app.get("/roles").acting_as(&user).await.assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn a_user_is_created_with_their_roles(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    // The default roles are named in the language of the system.
    let name = app::lang::Locale::of_system().message("privileges.roles.analyst.name", &[]);
    let analyst = AccessRole::query()
        .filter(AccessRole::name.eq(name.as_str()))
        .first_or_fail()
        .await?;

    app.post("/users")
        .acting_as(&admin)
        .json(json!({
            "name": "bob",
            "password": "un-secret-solide",
            "password_confirmation": "un-secret-solide",
            "roles": [analyst.id],
        }))
        .await
        .assert_created()
        .assert_json_path("data.roles.0.name", name.as_str())
        .assert_json_path("message.params.name", "bob");

    let bob = User::query().filter(User::name.eq("bob")).first_or_fail().await?;

    assert!(PrivilegeSet::of(&bob).await?.allows(Privilege::Export, None, None));

    app.post("/users")
        .acting_as(&admin)
        .json(json!({ "name": "carol" }))
        .await
        .assert_invalid(&["password"]);

    Ok(())
}

#[laravel::test]
async fn the_root_is_out_of_reach_of_the_other_administrators_and_of_deletion(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let root = the_root().await?;

    app.put(format!("/users/{}", root.id))
        .acting_as(&admin)
        .json(json!({ "name": "pirate" }))
        .await
        .assert_forbidden();
    app.delete(format!("/users/{}", root.id))
        .acting_as(&admin)
        .await
        .assert_forbidden();
    app.delete(format!("/users/{}", root.id))
        .acting_as(&root)
        .await
        .assert_invalid(&["user"]);
    app.delete(format!("/users/{}", admin.id))
        .acting_as(&admin)
        .await
        .assert_forbidden();

    assert_ne!(User::find_or_fail(root.id).await?.name, "pirate");

    Ok(())
}

#[laravel::test]
async fn a_role_is_created_renamed_and_deleted(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let response = app
        .post("/roles")
        .acting_as(&admin)
        .json(json!({ "name": "auditor" }))
        .await;

    response.assert_created();

    let id = response.json()["data"]["id"].as_u64().unwrap_or_default();

    app.put(format!("/roles/{id}"))
        .acting_as(&admin)
        .json(json!({ "name": "controller", "description": "Reads everything" }))
        .await
        .assert_ok()
        .assert_json_path("data.name", "controller");
    app.delete(format!("/roles/{id}")).acting_as(&admin).await.assert_ok();

    assert!(AccessRole::find(id).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn privileges_are_granted_and_revoked_with_the_grant_option_of_the_grantor(
    app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let grant = json!({
        "grantee_type": "user",
        "grantee_id": shop.alice.id,
        "privileges": ["select"],
        "project_id": shop.project.id.to_string(),
        "table": "orders",
    });

    app.post("/grants")
        .acting_as(&shop.owner)
        .json(grant.clone())
        .await
        .assert_ok()
        .assert_json_path(
            "data.statements.0",
            format!("GRANT SELECT ON `{}`.`orders` TO 'alice'", shop.project.name),
        );

    let mut more = grant.clone();

    more["privileges"] = json!(["create_user"]);

    app.post("/grants")
        .acting_as(&shop.owner)
        .json(more)
        .await
        .assert_invalid(&["privileges"]);

    app.delete("/grants")
        .acting_as(&shop.owner)
        .json(grant)
        .await
        .assert_ok();

    assert!(!PrivilegeSet::of(&shop.alice).await?.has_any_on(&shop.project.key()));

    // Without any grant option on the whole instance, nothing is granted there.
    app.post("/grants")
        .acting_as(&shop.owner)
        .json(json!({ "grantee_type": "user", "grantee_id": shop.alice.id, "privileges": ["select"] }))
        .await
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn who_holds_privileges_on_a_project_is_listed_to_who_may_share_it(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select], None).await?;

    app.get(format!("/grants/projects/{}", shop.project.id))
        .acting_as(&shop.owner)
        .await
        .assert_ok()
        .assert_json_path("data.tables", json!(["customers", "orders"]));
    app.get(format!("/grants/projects/{}", shop.project.id))
        .acting_as(&shop.alice)
        .await
        .assert_forbidden();

    // The owner reads the privileges of alice on the project, but not her others.
    app.get(format!(
        "/grants?grantee_type=user&grantee_id={}&project_id={}",
        shop.alice.id, shop.project.id
    ))
    .acting_as(&shop.owner)
    .await
    .assert_ok()
    .assert_json_path(
        "data.statements",
        json!([format!("GRANT SELECT ON `{}`.* TO 'alice'", shop.project.name)]),
    );
    app.get(format!("/grants?grantee_type=user&grantee_id={}", shop.alice.id))
        .acting_as(&shop.owner)
        .await
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn the_catalog_offers_the_projects_the_user_may_grant_on(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    DriverConfig::factory().create().await?;

    app.get("/grants/catalog")
        .acting_as(&shop.owner)
        .await
        .assert_ok()
        .assert_json_path(
            "data.projects",
            json!([{ "id": shop.project.id.to_string(), "name": shop.project.name }]),
        )
        .assert_json_path(
            "data.privileges.0",
            json!({ "value": "select", "keyword": "SELECT", "levels": ["global", "project", "table"] }),
        );

    Ok(())
}

#[laravel::test]
async fn the_projects_of_a_deleted_user_go_to_the_root_without_their_conversations(
    app: Application,
) -> laravel::Result<()> {
    let admin = admin().await?;
    let root = the_root().await?;
    let shop = Shop::open().await?;
    let workspace = std::env::temp_dir().join(format!("opendb-deleted-user-{}", laravel::str::ulid()));
    let mut project = shop.project.clone();

    laravel::model::update!(project {
        path: workspace.to_string_lossy().into_owned()
    })
    .await?;
    std::fs::create_dir_all(workspace.join(format!(".opendb/users/{}/sql", shop.owner.id)))?;
    std::fs::create_dir_all(workspace.join(format!(".opendb/users/{}/sql", admin.id)))?;
    create!(Conversation {
        user_id: shop.owner.id,
        project_id: project.id,
    })
    .await?;

    app.delete(format!("/users/{}", shop.owner.id))
        .acting_as(&admin)
        .await
        .assert_ok();

    assert_eq!(Project::find_or_fail(project.id).await?.user_id, root.id);
    assert_eq!(Conversation::query().count().await?, 0);
    assert!(!workspace.join(format!(".opendb/users/{}", shop.owner.id)).exists());
    assert!(workspace.join(format!(".opendb/users/{}", admin.id)).exists());

    std::fs::remove_dir_all(workspace)?;

    Ok(())
}

#[laravel::test]
async fn only_the_projects_the_user_holds_a_privilege_on_are_listed_and_opened(
    app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    DriverConfig::factory().create().await?;

    app.get(shop.url("")).acting_as(&shop.alice).await.assert_forbidden();

    shop.grant(&[Privilege::Select], Some("orders")).await?;

    app.get("/projects")
        .acting_as(&shop.alice)
        .await
        .assert_ok()
        .assert_json_count_at("data", 1)
        .assert_json_path("data.0.id", shop.project.id.to_string());
    app.get(shop.url("")).acting_as(&shop.alice).await.assert_ok();

    Ok(())
}

#[laravel::test]
async fn the_settings_of_a_project_need_manage_project(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select, Privilege::Update], None).await?;

    app.put(format!("/projects/{}/settings/info", shop.project.id))
        .acting_as(&shop.alice)
        .json(json!({ "name": "Other", "description": "x" }))
        .await
        .assert_forbidden()
        .assert_json_path("message", "privileges.errors.unauthorized");

    Ok(())
}

#[laravel::test]
async fn the_tables_out_of_reach_are_hidden_and_their_rows_refused(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select], Some("orders")).await?;

    app.get(shop.url("/tables"))
        .acting_as(&shop.alice)
        .await
        .assert_inertia()
        .component("projects/tables/index")
        .equals("tables.0.name", "orders")
        .missing("tables.1");
    app.get(shop.url("/tables/orders/rows"))
        .acting_as(&shop.alice)
        .await
        .assert_ok();
    app.get(shop.url("/tables/customers/rows"))
        .acting_as(&shop.alice)
        .await
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn a_change_of_the_grid_needs_the_privilege_of_its_kind(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select, Privilege::Update], Some("orders"))
        .await?;

    app.post(shop.url("/tables/orders/changes"))
        .acting_as(&shop.alice)
        .json(json!({ "changes": [{ "type": "delete", "key": { "id": 1 } }] }))
        .await
        .assert_forbidden()
        .assert_json_path(
            "message",
            json!({
                "key": "privileges.errors.denied",
                "params": { "privilege": "DELETE", "user": "alice", "table": "orders" },
            })
            .to_string(),
        );

    assert_eq!(shop.orders().await?, 3);

    Ok(())
}

#[laravel::test]
async fn the_sql_editor_runs_only_the_statements_the_privileges_allow(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select], Some("orders")).await?;

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&shop.alice)
        .json(json!({ "sql": "select count(*) as total from orders;\ndelete from orders;" }))
        .await
        .assert_ok()
        .assert_json_path("data.results", json!([]))
        .assert_json_path("data.error.index", 2);

    assert_eq!(shop.orders().await?, 3);

    Ok(())
}

#[laravel::test]
async fn a_script_of_the_console_runs_nothing_when_one_of_its_statements_is_refused(
    app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select, Privilege::Insert], Some("orders"))
        .await?;

    app.post(shop.url("/database/query"))
        .acting_as(&shop.alice)
        .json(json!({ "sql": "insert into orders (id, total) values (4, 40);\ndrop table orders;" }))
        .await
        .assert_ok()
        .assert_json_path("data.results", json!([]))
        .assert_json_path("data.error.index", 2);

    assert_eq!(shop.orders().await?, 3);

    Ok(())
}

#[laravel::test]
async fn a_script_is_checked_before_its_risky_statements_are_confirmed(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select, Privilege::Delete], Some("orders"))
        .await?;

    app.post(shop.url("/database/query/check"))
        .acting_as(&shop.alice)
        .json(json!({ "sql": "delete from orders;" }))
        .await
        .assert_ok()
        .assert_json_path("data.refused", false);
    app.post(shop.url("/database/query/check"))
        .acting_as(&shop.alice)
        .json(json!({ "sql": "delete from orders;\ntruncate table customers;" }))
        .await
        .assert_ok()
        .assert_json_path("data.refused", true);

    // Nothing ran.
    assert_eq!(shop.orders().await?, 3);

    Ok(())
}

#[laravel::test]
async fn a_result_of_the_sql_editor_is_editable_only_with_update(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let read = json!({ "sql": "select id, total from orders" });

    shop.grant(&[Privilege::Select], Some("orders")).await?;

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&shop.alice)
        .json(read.clone())
        .await
        .assert_ok()
        .assert_json_path("data.results.0.source", json!(null));

    shop.grant(&[Privilege::Update], Some("orders")).await?;

    app.post(shop.url("/sql-editor/run"))
        .acting_as(&shop.alice)
        .json(read)
        .await
        .assert_ok()
        .assert_json_path("data.results.0.source.table", "orders");

    Ok(())
}

#[laravel::test]
async fn the_ssh_tunnel_is_shown_only_to_who_manages_the_project(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select], Some("orders")).await?;

    app.get(shop.url(""))
        .acting_as(&shop.alice)
        .await
        .assert_inertia()
        .has("project.driver_config.database")
        .missing("project.driver_config.password")
        .missing("project.driver_config.ssh");

    Ok(())
}

#[laravel::test]
async fn the_shared_privileges_say_what_the_user_may_do_on_the_project(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select], Some("orders")).await?;

    app.get(shop.url(""))
        .acting_as(&shop.alice)
        .await
        .assert_inertia()
        .equals("auth.privileges.root", false)
        .equals("auth.privileges.project.tables", json!({ "orders": ["select"] }))
        .equals("auth.privileges.project.share", false);

    Ok(())
}

#[laravel::test]
async fn every_user_who_reaches_the_project_finds_their_archived_conversations(
    app: Application,
) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select], Some("orders")).await?;
    create!(Conversation {
        user_id: shop.alice.id,
        project_id: shop.project.id,
        is_archived: true,
    })
    .await?;

    app.get(format!("/projects/{}/settings/archived-conversations", shop.project.id))
        .acting_as(&shop.alice)
        .await
        .assert_ok()
        .assert_json_count_at("data", 1);

    Ok(())
}

#[laravel::test]
async fn a_conversation_is_refused_once_the_user_holds_nothing_on_its_project(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    shop.grant(&[Privilege::Select], Some("orders")).await?;

    let conversation = create!(Conversation {
        user_id: shop.alice.id,
        project_id: shop.project.id,
    })
    .await?;

    app.get(format!("/conversations/{}", conversation.id))
        .acting_as(&shop.alice)
        .await
        .assert_ok();

    privileges::revoke(
        None,
        &Grantee::User(shop.alice.clone()),
        &[Privilege::Select],
        Some(&shop.project),
        Some("orders"),
        false,
    )
    .await
    .map_err(|error| laravel::Error::msg(format!("{error:?}")))?;

    app.get(format!("/conversations/{}", conversation.id))
        .acting_as(&shop.alice)
        .await
        .assert_forbidden();

    Ok(())
}

/// The question of the login of the commands, which every command of the accounts asks first.
fn login_question() -> String {
    Locale::of_system().message("login.password", &[])
}

#[laravel::test]
async fn the_users_are_managed_from_the_terminal_with_the_rules_of_the_page(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let locale = Locale::of_system();
    let password = locale.message("users.fields.password", &[]);
    let confirmation = locale.message("users.fields.password_confirmation", &[]);
    let analyst = locale.message("privileges.roles.analyst.name", &[]);

    app.command_args(["user:create", "bob", "--role", &analyst, "--name", "admin"])
        .expects_password(login_question(), "password")
        .expects_password(&password, "un-secret-solide")
        .expects_password(&confirmation, "un-secret-solide")
        .await
        .assert_successful()
        .assert_error_output_contains(&locale.message("users.messages.created", &[("name", "bob")]));

    let bob = User::query().filter(User::name.eq("bob")).first_or_fail().await?;

    assert!(PrivilegeSet::of(&bob).await?.allows(Privilege::Export, None, None));

    // The name is unique and the confirmation must match, as on the page, with its messages.
    app.command_args(["user:create", "bob", "--role", &analyst, "--name", "admin"])
        .expects_password(login_question(), "password")
        .expects_password(&password, "un-secret-solide")
        .expects_password(&confirmation, "autre-chose")
        .await
        .assert_failed()
        .assert_error_output_contains(&locale.validation_message(
            "name",
            "validation.unique",
            Some("attributes.username"),
        ))
        .assert_error_output_contains(&locale.validation_message(
            "password",
            "validation.confirmed",
            Some("attributes.password"),
        ));

    // An unknown role is refused, and keeping its own name is no conflict.
    app.command_args(["user:update", "bob", "--role", "ghost", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_failed()
        .assert_error_output_contains(&locale.message("users.errors.unknown_role", &[("name", "ghost")]));
    app.command_args(["user:update", "bob", "--rename", "bob", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful();
    app.command_args(["user:update", "bob", "--rename", "robert", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful();
    app.command_args(["user:list", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful()
        .assert_output_contains("robert")
        .assert_output_contains(&analyst);

    // Nobody deletes the root, nor manages the accounts without CREATE USER.
    let root = the_root().await?;

    app.command_args(["user:delete", &root.name, "--force", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_failed()
        .assert_error_output_contains(&locale.message("users.errors.root_deleted", &[]));
    app.command_args(["user:list", "--name", "robert"])
        .expects_password(login_question(), "un-secret-solide")
        .await
        .assert_failed()
        .assert_error_output_contains(&locale.message("users.errors.denied", &[]));

    app.command_args(["user:delete", "robert", "--force", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful();
    assert!(User::find(bob.id).await?.is_none());
    assert_eq!(admin.name, "admin");

    Ok(())
}

#[laravel::test]
async fn the_roles_are_managed_from_the_terminal(app: Application) -> laravel::Result<()> {
    admin().await?;
    let alice = create!(User::factory() { name: "alice" }).await?;
    let locale = Locale::of_system();

    app.command_args([
        "role:create",
        "auditor",
        "--description",
        "Reads everything",
        "--name",
        "admin",
    ])
    .expects_password(login_question(), "password")
    .await
    .assert_successful();
    app.command_args(["role:update", "auditor", "--rename", "controller", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful();

    let role = AccessRole::query()
        .filter(AccessRole::name.eq("controller"))
        .first_or_fail()
        .await?;

    assert_eq!(role.description.as_deref(), Some("Reads everything"));

    app.command_args(["role:assign", "controller", "alice", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful();
    assert_eq!(role.user_ids().await?, vec![alice.id]);

    // The question names how many users lose the role.
    app.command_args(["role:delete", "controller", "--name", "admin"])
        .expects_password(login_question(), "password")
        .expects_confirmation(
            locale.choice("users.questions.delete_role", 1, &[("name", "controller")]),
            false,
        )
        .await
        .assert_successful();
    app.command_args(["role:assign", "controller", "alice", "--revoke", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful();
    assert!(role.user_ids().await?.is_empty());

    app.command_args(["role:delete", "controller", "--force", "--name", "admin"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful();
    assert!(AccessRole::find(role.id).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn privileges_are_granted_from_the_terminal_on_the_levels_they_allow(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let locale = Locale::of_system();
    let owner = shop.owner.name.clone();
    let project = shop.project.name.clone();

    app.command_args([
        "privilege:grant",
        "alice",
        "--privilege",
        "select,insert",
        "--project",
        &project,
        "--table",
        "orders",
        "--name",
        &owner,
    ])
    .expects_password(login_question(), "password")
    .await
    .assert_successful()
    .assert_output_contains("GRANT SELECT, INSERT ON");

    assert!(
        PrivilegeSet::of(&shop.alice)
            .await?
            .allows(Privilege::Insert, Some(&shop.project.key()), Some("orders"))
    );

    // A privilege of the administration is refused on a project, with the message of the page.
    app.command_args([
        "privilege:grant",
        "alice",
        "--privilege",
        "clone",
        "--project",
        &project,
        "--table",
        "orders",
        "--name",
        &owner,
    ])
    .expects_password(login_question(), "password")
    .await
    .assert_failed()
    .assert_error_output_contains(&locale.translate(&serde_json::json!({
        "key": "privileges.errors.invalid_level",
        "params": { "privilege": "CLONE", "level": { "key": "privileges.levels.table" } },
    })));
    app.command_args([
        "privilege:grant",
        "alice",
        "--privilege",
        "drop-everything",
        "--name",
        &owner,
    ])
    .expects_password(login_question(), "password")
    .await
    .assert_failed();

    app.command_args([
        "privilege:revoke",
        "alice",
        "--privilege",
        "all",
        "--project",
        &project,
        "--table",
        "orders",
        "--name",
        &owner,
    ])
    .expects_password(login_question(), "password")
    .await
    .assert_successful()
    .assert_output_contains("GRANT USAGE ON *.*");

    // Alice reads her own privileges, but not those of the others.
    app.command_args(["privilege:show", "--name", "alice"])
        .expects_password(login_question(), "password")
        .await
        .assert_successful()
        .assert_output_contains("TO 'alice'");
    app.command_args(["privilege:show", &owner, "--name", "alice"])
        .expects_password(login_question(), "password")
        .await
        .assert_failed();

    Ok(())
}
