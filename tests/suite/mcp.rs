use std::path::PathBuf;

use app::cloning::connection::Database;
use app::config::mcp::Mcp;
use app::lang::Locale;
use app::mcp::server::OpenDbServer;
use app::mcp::{self, AccessError, AccessFailure, McpSession};
use app::models::{ConnectionSettings, Driver, DriverConfig, McpToken, Project, ProjectStatus, User};
use app::privileges::{self, Grantee, Privilege};
use app::ssh::Tunnels;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use rmcp::ServiceExt;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf};

/// A SQLite shop: its customers, and three orders.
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

    async fn grant_alice(&self, privileges: &[Privilege], table: Option<&str>) -> laravel::Result<()> {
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

    async fn revoke_alice(&self, privileges: &[Privilege], table: Option<&str>) -> laravel::Result<()> {
        privileges::revoke(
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

    /// A token of the user on the shop, in clear.
    async fn token_of(&self, user: &User) -> laravel::Result<String> {
        match mcp::issue(user, &self.project, "Claude Code").await {
            Ok((_, plain_token)) => Ok(plain_token),
            Err(failure) => Err(laravel::Error::msg(format!("{failure:?}"))),
        }
    }
}

async fn refusal(plain_token: Option<&str>) -> Option<AccessError> {
    match mcp::authenticate(plain_token).await {
        Err(AccessFailure::Refused(error)) => Some(error),
        _ => None,
    }
}

async fn session(plain_token: &str) -> laravel::Result<McpSession> {
    mcp::authenticate(Some(plain_token))
        .await
        .map_err(|failure| laravel::Error::msg(format!("{failure:?}")))
}

#[laravel::test]
async fn a_token_is_issued_shown_once_and_revoked(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    let issued = app
        .post("/mcp-tokens")
        .acting_as(&shop.owner)
        .json(json!({ "name": "Claude Code", "project_id": shop.project.key() }))
        .await
        .assert_created()
        .json();
    let plain_token = issued["token"].as_str().unwrap_or_default();
    let id = issued["data"]["id"].as_str().unwrap_or_default();
    let server = &issued["config"]["mcpServers"][format!("opendb-{}", shop.project.name.to_lowercase())];

    assert!(plain_token.starts_with(McpToken::TOKEN_PREFIX), "{plain_token}");
    assert!(id.starts_with(McpToken::ID_PREFIX), "{id}");
    assert_eq!(issued["data"]["project"]["name"], shop.project.name.as_str());
    assert_eq!(server["args"], json!(["mcp:serve"]));
    assert_eq!(server["env"][mcp::TOKEN_VARIABLE], plain_token);
    assert!(
        server["env"]["APP_BASE_PATH"]
            .as_str()
            .is_some_and(|path| !path.is_empty())
    );

    // Only the hash is kept, and the list never gives the token again.
    let token = McpToken::find_of_user(shop.owner.id, id)
        .await?
        .expect("the token is saved");
    assert_ne!(token.token_hash, plain_token);
    let listed = app.get("/mcp-tokens").acting_as(&shop.owner).await.assert_ok().json();
    assert_eq!(listed["data"][0]["id"], id);
    assert_eq!(listed["data"][0]["project"]["name"], shop.project.name.as_str());
    assert!(!listed.to_string().contains(plain_token));
    assert!(listed["data"][0].get("token_hash").is_none());

    // Another user never reaches it.
    app.delete(format!("/mcp-tokens/{id}"))
        .acting_as(&shop.alice)
        .await
        .assert_not_found();
    app.delete(format!("/mcp-tokens/{id}"))
        .acting_as(&shop.owner)
        .await
        .assert_ok()
        .assert_json_path("message.key", "mcp.messages.revoked");

    assert!(McpToken::find_of_user(shop.owner.id, id).await?.is_none());
    assert_eq!(refusal(Some(plain_token)).await, Some(AccessError::UnknownToken));

    Ok(())
}

#[laravel::test]
async fn a_token_is_refused_on_a_project_out_of_reach(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let draft = Project::factory().draft().create().await?;

    app.post("/mcp-tokens")
        .acting_as(&shop.alice)
        .json(json!({ "name": "Cursor", "project_id": shop.project.key() }))
        .await
        .assert_invalid(&["project_id"]);
    app.post("/mcp-tokens")
        .acting_as(&shop.alice)
        .json(json!({ "name": "Cursor", "project_id": "nothing" }))
        .await
        .assert_status(422)
        .assert_json_path("errors.project_id.0", "validation.exists");
    app.post("/mcp-tokens")
        .acting_as(&User::factory().root().create().await?)
        .json(json!({ "name": "Cursor", "project_id": draft.key() }))
        .await
        .assert_invalid(&["project_id"]);
    app.post("/mcp-tokens")
        .acting_as(&shop.owner)
        .json(json!({ "name": "", "project_id": shop.project.key() }))
        .await
        .assert_invalid(&["name"]);

    assert!(McpToken::query().get().await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn the_access_is_checked_again_at_each_start(_app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;

    assert_eq!(refusal(None).await, Some(AccessError::MissingToken));
    assert_eq!(refusal(Some("  ")).await, Some(AccessError::MissingToken));
    assert_eq!(refusal(Some("odb_unknown")).await, Some(AccessError::UnknownToken));

    shop.grant_alice(&[Privilege::Select], Some("orders")).await?;
    let plain_token = shop.token_of(&shop.alice).await?;

    let started = session(&format!("  {plain_token}\n")).await?;
    assert_eq!(started.user.id, shop.alice.id);
    assert_eq!(started.project.id, shop.project.id);
    assert!(started.token.last_used_at.is_some());

    // Once alice loses her privileges, or the project its connection, the token no longer opens it.
    shop.revoke_alice(&[Privilege::Select], Some("orders")).await?;
    let out_of_reach = Some(AccessError::ProjectOutOfReach(shop.project.name.clone()));
    assert_eq!(refusal(Some(&plain_token)).await, out_of_reach);

    let owner_token = shop.token_of(&shop.owner).await?;
    let mut project = shop.project.clone();
    update!(project {
        status: ProjectStatus::Draft
    })
    .await?;
    assert_eq!(refusal(Some(&owner_token)).await, out_of_reach);

    assert_eq!(
        AccessError::ProjectOutOfReach("Shop".to_owned()).message(Locale::French),
        "Le projet « Shop » n'est pas accessible avec vos privilèges."
    );

    Ok(())
}

/// An MCP client talking to the server through a pipe, one JSON-RPC message per line.
struct Client {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    writer: WriteHalf<DuplexStream>,
    next_id: u64,
}

impl Client {
    /// Start the server on the session, and go through the handshake: the answer of `initialize` is returned.
    async fn connect(session: McpSession) -> laravel::Result<(Self, Value)> {
        let (client_end, server_end) = tokio::io::duplex(1 << 20);
        let server = OpenDbServer::new(session).await?;

        tokio::spawn(async move {
            if let Ok(running) = server.serve(tokio::io::split(server_end)).await {
                let _ = running.waiting().await;
            }
        });

        let (reader, writer) = tokio::io::split(client_end);
        let mut client = Self {
            lines: BufReader::new(reader).lines(),
            writer,
            next_id: 0,
        };
        let initialized = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "tests", "version": "1.0.0" },
                }),
            )
            .await?;

        client
            .send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;

        Ok((client, initialized))
    }

    async fn send(&mut self, message: Value) -> laravel::Result<()> {
        self.writer
            .write_all(format!("{message}\n").as_bytes())
            .await
            .map_err(|error| laravel::Error::msg(error.to_string()))
    }

    async fn request(&mut self, method: &str, params: Value) -> laravel::Result<Value> {
        self.next_id += 1;

        let id = self.next_id;

        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;

        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|error| laravel::Error::msg(error.to_string()))?
                .ok_or_else(|| laravel::Error::msg("the server closed the pipe"))?;
            let message: Value = serde_json::from_str(&line).map_err(|error| laravel::Error::msg(error.to_string()))?;

            if message["id"] == json!(id) {
                return Ok(message);
            }
        }
    }

    /// The result of the call of a tool: its text, and whether it failed.
    async fn call(&mut self, tool: &str, arguments: Value) -> laravel::Result<(String, bool)> {
        let answer = self
            .request("tools/call", json!({ "name": tool, "arguments": arguments }))
            .await?;
        let result = &answer["result"];

        Ok((
            result["content"][0]["text"].as_str().unwrap_or_default().to_owned(),
            result["isError"].as_bool().unwrap_or(false),
        ))
    }
}

/// The journal of the calls is written in a file of its own, out of the application's storage.
fn journaled_app() -> Application {
    let journal = std::env::temp_dir().join(format!("opendb-mcp-{}.log", laravel::str::ulid()));

    app::testing::configure()
        .with_env("OPENDB_MCP_LOG", journal.to_string_lossy().into_owned())
        .create()
}

#[laravel::test(app = journaled_app)]
async fn an_external_agent_reads_the_database_as_its_user(_app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    shop.grant_alice(&[Privilege::Select], Some("orders")).await?;
    let started = session(&shop.token_of(&shop.alice).await?).await?;
    let token_id = started.token.id.clone();
    let (mut client, initialized) = Client::connect(started).await?;

    let instructions = initialized["result"]["instructions"].as_str().unwrap_or_default();
    assert!(instructions.contains("SQLite"), "{instructions}");
    assert!(instructions.contains(&shop.project.name), "{instructions}");

    let listed = client.request("tools/list", json!({})).await?;
    let tools = listed["result"]["tools"].as_array().cloned().unwrap_or_default();
    let names: Vec<&str> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert_eq!(
        names,
        [
            "list_tables",
            "focus_table",
            "database_schema",
            "read_query",
            "explain_query",
            "profile_table"
        ]
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == json!(true))
    );
    assert!(
        !tools[5]["description"]
            .as_str()
            .unwrap_or_default()
            .contains("interface")
    );

    // Alice only sees the orders.
    let (tables, failed) = client.call("list_tables", json!({})).await?;
    assert!(
        !failed && tables.contains("orders") && !tables.contains("customers"),
        "{tables}"
    );

    let (total, failed) = client
        .call(
            "read_query",
            json!({ "query": "select sum(total) as total from orders", "bindings": {} }),
        )
        .await?;
    assert!(!failed && total.contains("60"), "{total}");

    for query in ["select * from customers", "delete from orders"] {
        let (refused, failed) = client
            .call("read_query", json!({ "query": query, "bindings": {} }))
            .await?;
        assert!(failed, "{query}: {refused}");
    }

    let (profile, failed) = client.call("profile_table", json!({ "tableName": "orders" })).await?;
    let profile: Value = serde_json::from_str(&profile).map_err(|error| laravel::Error::msg(error.to_string()))?;
    assert!(!failed);
    assert_eq!(profile["totalRows"], 3);
    assert_eq!(profile["columns"][1]["name"], "total");

    let (_, failed) = client
        .call("profile_table", json!({ "tableName": "customers" }))
        .await?;
    assert!(failed);

    let (plan, failed) = client
        .call(
            "explain_query",
            json!({ "query": "select * from orders where total > 15", "bindings": {} }),
        )
        .await?;
    assert!(!failed, "{plan}");

    let (refused, failed) = client
        .call(
            "explain_query",
            json!({ "query": "delete from orders", "bindings": {} }),
        )
        .await?;
    assert!(failed, "{refused}");

    let unknown = client
        .request("tools/call", json!({ "name": "write_query", "arguments": {} }))
        .await?;
    assert!(
        unknown["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("write_query"))
    );

    // Every call is written to the journal.
    let journal = std::fs::read_to_string(laravel::config().section::<Mcp>().log()).unwrap_or_default();
    assert_eq!(journal.lines().count(), 8, "{journal}");
    assert!(journal.lines().all(|line| line.contains(&token_id)), "{journal}");
    assert!(journal.contains(r#""failed":true"#));

    Ok(())
}

#[laravel::test]
async fn the_tokens_are_managed_from_the_terminal(app: Application) -> laravel::Result<()> {
    let shop = Shop::open().await?;
    let locale = Locale::of_system();
    let password = locale.message("login.password", &[]);
    let owner = shop.owner.name.clone();
    let project = shop.project.name.clone();

    app.command_args(["mcp:token-create", "Zed", "--project", &project, "--name", &owner])
        .expects_password(&password, "password")
        .await
        .assert_successful()
        .assert_output_contains(McpToken::TOKEN_PREFIX)
        .assert_output_contains("mcp:serve")
        .assert_error_output_contains(&locale.message("mcp.messages.shown_once", &[]));

    let token = McpToken::of_user(shop.owner.id)
        .await?
        .pop()
        .expect("the token is saved");
    assert_eq!(token.name, "Zed");

    app.command_args(["mcp:token-list", "--name", &owner])
        .expects_password(&password, "password")
        .await
        .assert_successful()
        .assert_output_contains(&token.id)
        .assert_output_contains(&project);

    app.command_args(["mcp:token-create", "Zed", "--project", &project, "--name", &owner])
        .expects_password(&password, "wrong")
        .await
        .assert_failed()
        .assert_error_output_contains(&locale.message("console.invalid_credentials", &[]));

    // Alice may not open the project, nor revoke the token of the owner.
    app.command_args(["mcp:token-create", "Zed", "--project", &project, "--name", "alice"])
        .expects_password(&password, "password")
        .await
        .assert_failed()
        .assert_error_output_contains(&locale.message("console.project_not_found", &[("project", &project)]));
    app.command_args(["mcp:token-revoke", &token.id, "--force", "--name", "alice"])
        .expects_password(&password, "password")
        .await
        .assert_failed();

    app.command_args(["mcp:token-revoke", &token.id, "--force", "--name", &owner])
        .expects_password(&password, "password")
        .await
        .assert_successful()
        .assert_error_output_contains(&locale.message("mcp.messages.revoked", &[("name", "Zed")]));
    assert!(McpToken::of_user(shop.owner.id).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn the_server_refuses_to_start_without_a_token(app: Application) -> laravel::Result<()> {
    if std::env::var_os(mcp::TOKEN_VARIABLE).is_some() {
        return Ok(());
    }

    app.command("mcp:serve")
        .await
        .assert_failed()
        .assert_error_output_contains(&AccessError::MissingToken.message(Locale::of_system()));

    Ok(())
}
