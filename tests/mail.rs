mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use app::ai::instructions::AccessMode;
use app::ai::tools::Toolbox;
use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Conversation, Driver, DriverConfig, MailRecipient, Project, User};
use app::ssh::Tunnels;
use app::tables::Schemas;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use support::fake_model::{FakeModel, MODEL, Script};

/// An SMTP server answering every command, keeping the data of each mail it receives.
struct FakeSmtp {
    port: u16,
    mails: Arc<Mutex<Vec<String>>>,
}

impl FakeSmtp {
    async fn start() -> FakeSmtp {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let port = listener.local_addr().expect("an address").port();
        let mails = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&mails);

        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let received = Arc::clone(&received);

                tokio::spawn(async move {
                    let (reader, mut writer) = stream.into_split();
                    let mut lines = BufReader::new(reader).lines();
                    let mut data: Option<String> = None;

                    writer.write_all(b"220 fake ESMTP\r\n").await.ok();

                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(mail) = data.as_mut() {
                            if line == "." {
                                received.lock().unwrap().push(data.take().unwrap_or_default());
                                writer.write_all(b"250 queued\r\n").await.ok();
                            } else {
                                mail.push_str(&line);
                                mail.push('\n');
                            }

                            continue;
                        }

                        let reply: &[u8] = match line.get(..4).unwrap_or_default().to_uppercase().as_str() {
                            "EHLO" | "HELO" => b"250 fake\r\n",
                            "DATA" => {
                                data = Some(String::new());

                                b"354 go on\r\n"
                            }
                            "QUIT" => {
                                writer.write_all(b"221 bye\r\n").await.ok();

                                break;
                            }
                            _ => b"250 OK\r\n",
                        };

                        writer.write_all(reply).await.ok();
                    }
                });
            }
        });

        FakeSmtp { port, mails }
    }

    fn mails(&self) -> Vec<String> {
        self.mails.lock().unwrap().clone()
    }
}

fn smtp_settings(port: u16) -> Value {
    json!({
        "host": "127.0.0.1",
        "port": port,
        "encryption": null,
        "username": "",
        "password": "",
        "from_address": "Me@Example.com",
        "from_name": "Me",
    })
}

/// A project working in its own folder, on an empty SQLite database.
async fn project_config() -> laravel::Result<(DriverConfig, PathBuf)> {
    let database = std::env::temp_dir().join(format!("opendb-test-{}.sqlite", laravel::str::ulid()));
    let root = std::env::temp_dir().join(format!("opendb-work-{}", laravel::str::ulid()));
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let settings = ConnectionSettings {
        driver: Driver::Sqlite,
        host: None,
        port: None,
        username: None,
        password: None,
        database: database.to_string_lossy().into_owned(),
        ssh: None,
        trusted_host_key: None,
    };

    Database::open(&settings, &tunnels, true).await?.close().await;
    std::fs::create_dir_all(&root)?;

    let config = create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: database.to_string_lossy().into_owned(),
    })
    .await?;
    let mut project = Project::find_or_fail(config.project_id).await?;

    update!(project {
        path: root.to_string_lossy().into_owned()
    })
    .await?;

    Ok((config, root))
}

/// An export of the user in the working folder, as ExportDatabase writes it.
fn exported(root: &Path, user_id: u64, name: &str, contents: &str) -> laravel::Result<String> {
    let relative = format!(".opendb/users/{user_id}/exports/{name}");
    let path = root.join(&relative);

    std::fs::create_dir_all(path.parent().unwrap_or(root))?;
    std::fs::write(path, contents)?;

    Ok(relative)
}

#[laravel::test]
async fn the_smtp_settings_keep_their_password_without_ever_showing_it(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.get("/mail-settings")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("data", Value::Null);

    let mut settings = smtp_settings(587);
    settings["password"] = json!("secret");
    settings["encryption"] = json!("tls");

    app.put("/mail-settings")
        .acting_as(&user)
        .json(&settings)
        .await
        .assert_ok()
        .assert_json_path("message", "mail.messages.smtp_saved");

    // An empty password keeps the saved one.
    settings["password"] = json!("");
    settings["host"] = json!("smtp.example.com");
    app.put("/mail-settings")
        .acting_as(&user)
        .json(&settings)
        .await
        .assert_ok();

    let shown = app.get("/mail-settings").acting_as(&user).await.assert_ok().json();
    assert_eq!(shown["data"]["host"], "smtp.example.com");
    assert_eq!(shown["data"]["encryption"], "tls");
    assert_eq!(shown["data"]["has_password"], true);
    assert!(shown["data"].get("password").is_none(), "{shown}");

    let saved = app::models::MailSetting::of(user.id).await?.expect("saved settings");
    assert_eq!(saved.secret(), Some("secret"));

    settings["from_address"] = json!("not an address");
    settings["port"] = json!(0);
    app.put("/mail-settings")
        .acting_as(&user)
        .json(&settings)
        .await
        .assert_status(422)
        .assert_json_path("errors.from_address.0", "validation.email")
        .assert_json_path(
            "errors.port.0",
            r#"{"key":"validation.between.numeric","params":{"min":1,"max":65535}}"#,
        );

    // Every user has their own server.
    app.get("/mail-settings")
        .acting_as(&User::factory().root().create().await?)
        .await
        .assert_json_path("data", Value::Null);

    Ok(())
}

#[laravel::test]
async fn the_connection_test_signs_in_to_the_server_without_saving_it(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let smtp = FakeSmtp::start().await;

    app.post("/mail-settings/test")
        .acting_as(&user)
        .json(smtp_settings(smtp.port))
        .await
        .assert_ok()
        .assert_json_path("success", true)
        .assert_json_path("message", "mail.messages.smtp_connected");

    let closed = TcpListener::bind("127.0.0.1:0").await?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);

    app.post("/mail-settings/test")
        .acting_as(&user)
        .json(smtp_settings(closed_port))
        .await
        .assert_ok()
        .assert_json_path("success", false);

    assert!(app::models::MailSetting::of(user.id).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn the_allowed_recipients_belong_to_their_user(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    app.put("/mail-settings")
        .acting_as(&user)
        .json(smtp_settings(25))
        .await
        .assert_ok();

    let added = app
        .post("/mail-recipients")
        .acting_as(&user)
        .json(json!({ "email": " Ada@Example.com ", "name": "Ada" }))
        .await
        .assert_status(201)
        .json();
    assert_eq!(added["data"]["email"], "ada@example.com");

    app.post("/mail-recipients")
        .acting_as(&user)
        .json(json!({ "email": "bob@example.com" }))
        .await
        .assert_status(201);

    for (email, key) in [
        ("ADA@example.com", "mail.errors.already_allowed"),
        ("me@example.com", "mail.errors.already_allowed"),
    ] {
        let refused = app
            .post("/mail-recipients")
            .acting_as(&user)
            .json(json!({ "email": email }))
            .await
            .assert_status(422)
            .json();
        let error = refused["errors"]["email"][0].as_str().unwrap_or_default();
        assert!(error.contains(key), "{error}");
    }

    app.post("/mail-recipients")
        .acting_as(&user)
        .json(json!({ "email": "nobody" }))
        .await
        .assert_status(422)
        .assert_json_path("errors.email.0", "validation.email");

    let listed = app.get("/mail-recipients").acting_as(&user).await.assert_ok().json();
    let emails: Vec<&str> = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|recipient| recipient["email"].as_str())
        .collect();
    assert_eq!(emails, ["ada@example.com", "bob@example.com"]);

    let id = added["data"]["id"].as_u64().unwrap();
    app.delete(format!("/mail-recipients/{id}"))
        .acting_as(&User::factory().root().create().await?)
        .await
        .assert_not_found();
    app.delete(format!("/mail-recipients/{id}"))
        .acting_as(&user)
        .await
        .assert_ok();
    assert_eq!(MailRecipient::of_user(user.id).await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn the_agent_asks_before_changing_the_allowed_recipients(_app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let (config, root) = project_config().await?;
    let mut tools = Toolbox::new(
        AccessMode::ReadWrite,
        Some(config),
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    )
    .with_files(&root.to_string_lossy(), user.id);

    create!(MailRecipient {
        user_id: user.id,
        email: "ada@example.com",
        name: Some("Ada".to_owned()),
    })
    .await?;

    let approval = |action: &str, email: &str| json!({ "action": action, "email": email });

    assert_eq!(
        tools
            .approval("ManageMailRecipients", &approval("add", "Bob@Example.com"))
            .await,
        Some(json!({ "key": "ai.approvals.add_recipient", "params": { "email": "bob@example.com" } }).to_string())
    );
    assert_eq!(
        tools
            .approval("ManageMailRecipients", &approval("remove", "ada@example.com"))
            .await,
        Some(json!({ "key": "ai.approvals.remove_recipient", "params": { "email": "ada@example.com" } }).to_string())
    );
    // What changes nothing, or can't be done, answers at once.
    assert_eq!(
        tools
            .approval("ManageMailRecipients", &approval("add", "ada@example.com"))
            .await,
        None
    );
    assert_eq!(
        tools
            .approval("ManageMailRecipients", &approval("remove", "bob@example.com"))
            .await,
        None
    );
    assert_eq!(
        tools.approval("ManageMailRecipients", &approval("add", "nobody")).await,
        None
    );
    assert_eq!(
        tools.approval("SendMail", &json!({})).await,
        Some(json!({ "key": "ai.approvals.form_input", "params": {} }).to_string())
    );

    assert_eq!(
        tools
            .call("ManageMailRecipients", &approval("add", "ada@example.com"))
            .await,
        "The address \"ada@example.com\" is already among the allowed recipients."
    );
    assert_eq!(
        tools
            .call("ManageMailRecipients", &approval("add", "Bob@Example.com"))
            .await,
        "\"bob@example.com\" is now one of the allowed recipients."
    );
    assert_eq!(
        tools.call("ManageMailRecipients", &json!({ "action": "list" })).await,
        "Allowed recipients:\n- ada@example.com (Ada)\n- bob@example.com"
    );
    assert_eq!(
        tools
            .call("ManageMailRecipients", &approval("remove", "ada@example.com"))
            .await,
        "\"ada@example.com\" is no longer one of the allowed recipients."
    );
    assert_eq!(
        tools.call("ManageMailRecipients", &json!({ "action": "remove" })).await,
        "The `email` parameter is required for the `remove` action."
    );

    // The tools change the database: they belong to the read-write mode only.
    let reading = Toolbox::new(
        AccessMode::ReadOnly,
        None,
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    );
    let names: Vec<String> = reading.definitions().iter().map(|tool| tool.name.to_string()).collect();
    assert!(!names.iter().any(|name| name.contains("Mail")), "{names:?}");

    Ok(())
}

/// The answer of the agent sent back by the page, with what the user decided for the SendMail call.
fn decided(input: &Value, approved: bool) -> Value {
    json!({
        "id": "page-answer",
        "role": "assistant",
        "parts": [{
            "type": "tool-SendMail",
            "toolCallId": "call_1",
            "state": "approval-responded",
            "input": input,
            "approval": { "id": "call_1", "approved": approved },
        }],
    })
}

fn chat(messages: Value) -> Value {
    json!({
        "messages": messages,
        "trigger": "submit-message",
        "provider": "fake",
        "model": MODEL,
        "access_mode": "read-write",
    })
}

#[laravel::test]
async fn a_mail_is_sent_as_the_user_submitted_it_once_approved(app: Application) -> laravel::Result<()> {
    let smtp = FakeSmtp::start().await;
    let user = User::factory().root().create().await?;
    let (config, root) = project_config().await?;
    let export = exported(&root, user.id, "shop.csv", "id,total\n1,42\n")?;
    let proposal = json!({
        "to": ["Ada@Example.com"],
        "subject": "Export",
        "body": "Bonjour,\\n\\nVoici l'export.",
        "attachments": [export, "../secret.txt"],
    });
    let arguments: &'static str = Box::leak(proposal.to_string().into_boxed_str());
    let fake = FakeModel::start(Script {
        tool_call: Some(("SendMail", arguments)),
        text: vec!["Le mail est parti."],
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: config.project_id,
        title: Some("Mail".to_string()),
    })
    .await?;
    let chat_url = format!("/conversations/{}/chat", conversation.id);
    let form_url = format!("/conversations/{}/tool-calls/call_1/mail", conversation.id);
    let asks =
        json!({ "id": "page-message", "role": "user", "parts": [{ "type": "text", "text": "Envoie l'export à Ada" }] });

    std::fs::write(root.join("secret.txt"), "secret")?;
    app.put("/mail-settings")
        .acting_as(&user)
        .json(smtp_settings(smtp.port))
        .await
        .assert_ok();
    create!(MailRecipient {
        user_id: user.id,
        email: "ada@example.com",
    })
    .await?;

    app.post(&chat_url)
        .acting_as(&user)
        .json(chat(json!([asks])))
        .await
        .assert_ok()
        .assert_see_in_order(&[r#""type":"tool-approval-request""#, "ai.approvals.form_input"]);

    // The file out of the exports folder is shown, with why it can't be attached.
    let attachments = app
        .get(format!("{form_url}/attachments"))
        .acting_as(&user)
        .await
        .assert_ok()
        .json();
    let files = &attachments["data"]["files"];
    assert_eq!(files[0]["name"], "shop.csv");
    assert_eq!(files[0]["extension"], "csv");
    assert_eq!(files[0]["size"], 14);
    assert_eq!(files[0]["error"], Value::Null);
    assert!(
        files[1]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("mail.errors.attachment_refused")
    );
    assert_eq!(attachments["data"]["maxTotalBytes"], 20 * 1024 * 1024);

    let submit = |to: Value, attachments: Value| json!({ "to": to, "subject": "Export du jour", "body": "Bonjour,\n\nVoici l'export.", "attachments": attachments });
    let refused = app
        .post(&form_url)
        .acting_as(&user)
        .json(submit(json!(["ada@example.com", "eve@example.com"]), json!([export])))
        .await
        .assert_status(422)
        .json();
    assert!(
        refused["errors"]["to"][0]
            .as_str()
            .unwrap_or_default()
            .contains("mail.errors.recipients_refused")
    );

    // An address typed wrong is pointed at by its place in the list.
    let refused = app
        .post(&form_url)
        .acting_as(&user)
        .json(submit(json!(["ada@example.com", "Pas une adresse"]), json!([export])))
        .await
        .assert_status(422)
        .json();
    assert_eq!(
        refused["errors"]["to.1"][0],
        json!({ "key": "mail.errors.invalid_address", "params": { "email": "pas une adresse" } }).to_string(),
        "{refused}"
    );
    assert!(refused["errors"].get("to.0").is_none(), "{refused}");

    let refused = app
        .post(&form_url)
        .acting_as(&user)
        .json(submit(json!(["ada@example.com"]), json!(["../secret.txt"])))
        .await
        .assert_status(422)
        .json();
    assert!(
        refused["errors"]["attachments"][0]
            .as_str()
            .unwrap_or_default()
            .contains("mail.errors.attachment_refused")
    );

    app.post(&form_url)
        .acting_as(&user)
        .json(submit(json!(["ADA@example.com", "me@example.com"]), json!([export])))
        .await
        .assert_ok()
        .assert_json_path("data.to", json!(["ada@example.com", "me@example.com"]));

    assert!(smtp.mails().is_empty(), "nothing is sent before the approval");

    app.post(&chat_url)
        .acting_as(&user)
        .json(chat(json!([asks, decided(&proposal, true)])))
        .await
        .assert_ok()
        .assert_see_in_order(&[r#""type":"tool-output-available""#, r#""delta":"Le mail est parti.""#]);

    let told = fake.streamed_requests()[1]["messages"][3]["content"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(told.contains("- Recipients: ada@example.com, me@example.com"), "{told}");
    assert!(told.contains("- Attachments: shop.csv"), "{told}");
    assert!(
        told.contains(r#"you had proposed "Export", the sent subject is "Export du jour""#),
        "{told}"
    );
    assert!(told.contains("attachments not sent: ../secret.txt"), "{told}");
    assert!(!told.contains("rewrote the body"), "{told}");

    let mails = smtp.mails();
    assert_eq!(mails.len(), 1);
    assert!(mails[0].contains("Subject: Export du jour"), "{}", mails[0]);
    assert!(mails[0].contains("From: Me <Me@Example.com>"), "{}", mails[0]);
    assert!(mails[0].contains("filename=\"shop.csv\""), "{}", mails[0]);
    // The body goes as its text, and as HTML for the clients that show it, its line breaks kept.
    assert!(mails[0].contains("Content-Type: text/plain"), "{}", mails[0]);
    assert!(mails[0].contains("Content-Type: text/html"), "{}", mails[0]);
    assert!(
        mails[0].contains("Bonjour,<br />\n<br />\nVoici l&#039;export."),
        "{}",
        mails[0]
    );

    // The call no longer waits: its form is gone.
    app.post(&form_url)
        .acting_as(&user)
        .json(submit(json!(["ada@example.com"]), json!([])))
        .await
        .assert_not_found();

    Ok(())
}
