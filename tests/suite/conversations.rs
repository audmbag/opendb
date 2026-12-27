use std::time::Duration;

use app::models::{
    AiModel, Conversation, ConversationMessage, DriverConfig, MessagePart, MessageStatus, Project, Role, ToolPart,
    ToolState, User,
};
use laravel::db::Json;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::support::fake_model::{FakeModel, MODEL, Script};

/// A project with its connection, and a conversation of the user there.
async fn conversation_of(user: &User) -> laravel::Result<(Project, Conversation)> {
    let config = DriverConfig::factory().create().await?;
    let project = Project::find_or_fail(config.project_id).await?;
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: Some("Ventes".to_string()),
    })
    .await?;

    Ok((project, conversation))
}

fn user_message(text: &str) -> Value {
    json!({ "id": "page-message", "role": "user", "parts": [{ "type": "text", "text": text }] })
}

async fn say(conversation: &Conversation, role: Role, text: &str) -> laravel::Result<ConversationMessage> {
    create!(ConversationMessage {
        conversation_id: conversation.id,
        role,
        parts: Json(vec![MessagePart::Text { text: text.to_string() }]),
        provider: (role == Role::Assistant).then(|| "fake".to_string()),
        model: (role == Role::Assistant).then(|| MODEL.to_string()),
    })
    .await
}

#[laravel::test]
async fn a_conversation_starts_at_once_and_the_model_writes_its_title(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        title: "**« Ventes du mois »**.",
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;

    let response = app
        .post(format!("/{}/conversations", config.project_id))
        .acting_as(&user)
        .json(json!({ "message": "Quelles sont les ventes du mois ?", "provider": "fake", "model": MODEL }))
        .await;
    response.assert_ok().assert_json_path("conversation.title", Value::Null);

    let id: String = serde_json::from_str::<Value>(&response.text())?["conversation"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    let mut title = None;
    for _ in 0..100 {
        title = Conversation::query()
            .get()
            .await?
            .into_iter()
            .find(|conversation| conversation.id.to_string() == id)
            .and_then(|conversation| conversation.title);

        if title.is_some() {
            break;
        }

        laravel::task::sleep(20.milliseconds()).await;
    }

    assert_eq!(title.as_deref(), Some("Ventes du mois"));

    Ok(())
}

#[laravel::test]
async fn a_model_turned_off_since_is_refused(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script::default()).await;
    let mut provider = fake.provider().await?;
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;

    let models: Vec<AiModel> = provider
        .listed_models()
        .iter()
        .cloned()
        .map(|model| AiModel { active: false, ..model })
        .collect();
    update!(provider {
        models: Some(Json(models))
    })
    .await?;

    app.post(format!("/{}/conversations", config.project_id))
        .acting_as(&user)
        .json(json!({ "message": "Bonjour", "provider": "fake", "model": MODEL }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["model"]);

    assert_eq!(Conversation::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn the_answer_is_streamed_to_the_page_then_saved(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        reasoning: vec!["Je cherche."],
        text: vec!["Bonjour", " !"],
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (_, conversation) = conversation_of(&user).await?;

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({
            "messages": [user_message("Salut")],
            "trigger": "submit-message",
            "provider": "fake",
            "model": MODEL,
            "locale": "fr",
        }))
        .await
        .assert_ok()
        .assert_header_contains("content-type", "text/event-stream")
        .assert_header("x-vercel-ai-ui-message-stream", "v1")
        .assert_see_in_order(&[
            r#""type":"start""#,
            r#""delta":"Je cherche.""#,
            r#""delta":"Bonjour""#,
            r#""delta":" !""#,
            r#""data":"fake""#,
            r#""type":"finish""#,
            "data: [DONE]",
        ]);

    let messages = conversation.messages().await?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].text(), "Salut");
    assert_eq!(
        messages[1].parts.0,
        [
            MessagePart::Reasoning {
                text: "Je cherche.".to_string()
            },
            MessagePart::Text {
                text: "Bonjour !".to_string()
            },
        ]
    );
    assert_eq!(messages[1].status, MessageStatus::Completed);
    assert_eq!(messages[1].model.as_deref(), Some(MODEL));
    assert_eq!(
        messages[1].usage.as_ref().and_then(|usage| usage.output_tokens),
        Some(3)
    );

    let sent = &fake.streamed_requests()[0]["messages"];
    assert!(
        sent[0]["content"]
            .as_str()
            .is_some_and(|system| system.contains("Always answer the user in French"))
    );
    assert_eq!(sent[1], json!({ "role": "user", "content": "Salut" }));

    Ok(())
}

#[laravel::test]
async fn an_answer_asked_again_replaces_the_previous_one(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        text: vec!["Nouvelle réponse"],
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (_, conversation) = conversation_of(&user).await?;
    say(&conversation, Role::User, "Combien de clients ?").await?;
    say(&conversation, Role::Assistant, "Ancienne réponse").await?;

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({
            "messages": [user_message("Combien de clients ?")],
            "trigger": "regenerate-message",
            "provider": "fake",
            "model": MODEL,
        }))
        .await
        .assert_ok();

    let texts: Vec<String> = conversation
        .messages()
        .await?
        .iter()
        .map(ConversationMessage::text)
        .collect();
    assert_eq!(texts, ["Combien de clients ?", "Nouvelle réponse"]);

    let sent = &fake.streamed_requests()[0]["messages"];
    assert_eq!(sent.as_array().map(Vec::len), Some(2));
    assert_eq!(sent[1]["content"], "Combien de clients ?");

    Ok(())
}

#[laravel::test]
async fn a_failure_of_the_provider_is_explained_and_its_answer_not_saved(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        failure: Some((429, r#"{"error":{"message":"Too many requests"}}"#)),
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (_, conversation) = conversation_of(&user).await?;

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({ "messages": [user_message("Salut")], "provider": "fake", "model": MODEL }))
        .await
        .assert_ok()
        .assert_see_in_order(&[
            r#""type":"data-stream-error""#,
            "chat.stream_errors.rate_limited",
            r#""type":"error""#,
        ]);

    let messages = conversation.messages().await?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].role, Role::User);

    Ok(())
}

#[laravel::test]
async fn an_answer_stopped_in_its_first_words_keeps_them(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        text: vec!["Il était ", "une fois"],
        unfinished: true,
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (_, conversation) = conversation_of(&user).await?;

    let answer = async {
        app.post(format!("/conversations/{}/chat", conversation.id))
            .acting_as(&user)
            .json(json!({ "messages": [user_message("Raconte.")], "provider": "fake", "model": MODEL }))
            .await
            .assert_ok()
            .assert_see("une fois");
    };
    let stop = async {
        while fake.streamed_requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;

        app.post(format!("/conversations/{}/cancel", conversation.id))
            .acting_as(&user)
            .await
            .assert_no_content();
    };
    tokio::join!(answer, stop);

    let messages = conversation.messages().await?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].status, MessageStatus::Cancelled);
    assert_eq!(messages[1].text(), "Il était une fois");

    Ok(())
}

#[laravel::test]
async fn the_page_shows_the_messages_with_the_model_that_wrote_them(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let (project, conversation) = conversation_of(&user).await?;
    say(&conversation, Role::User, "Salut").await?;
    let mut answer = say(&conversation, Role::Assistant, "Bonj").await?;
    update!(answer {
        status: MessageStatus::Cancelled
    })
    .await?;

    app.get(format!("/{}/chat/{}", project.id, conversation.id))
        .acting_as(&user)
        .await
        .assert_inertia()
        .component("projects/conversation/conversation")
        .equals("conversation.title", "Ventes")
        .has_count("initialMessages", 2)
        .equals("initialMessages.0.role", "user")
        .equals("initialMessages.1.parts.0.text", "Bonj")
        .equals("initialMessages.1.parts.1.type", "data-provider")
        .equals("initialMessages.1.parts.2.data", MODEL)
        .equals("initialMessages.1.parts.3.type", "data-cancelled");

    Ok(())
}

#[laravel::test]
async fn nobody_else_reads_a_conversation(app: Application) -> laravel::Result<()> {
    let owner = User::factory().root().create().await?;
    let other = User::factory().root().create().await?;
    let (project, conversation) = conversation_of(&owner).await?;

    app.get(format!("/{}/chat/{}", project.id, conversation.id))
        .acting_as(&other)
        .await
        .assert_not_found();
    app.get(format!("/conversations/{}", conversation.id))
        .acting_as(&other)
        .await
        .assert_not_found();
    app.post(format!("/conversations/{}/cancel", conversation.id))
        .acting_as(&other)
        .await
        .assert_not_found();
    app.get(format!("/{}/conversations", project.id))
        .acting_as(&other)
        .await
        .assert_ok()
        .assert_json_count_at("data", 0);

    Ok(())
}

/// A pixel in PNG, as the prompt of the page joins it.
const PIXEL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn message_with_files(text: &str, count: usize) -> Value {
    let files = (0..count).map(|index| {
        json!({ "type": "file", "mediaType": "image/png", "filename": format!("pixel-{index}.png"), "url": PIXEL })
    });

    json!({
        "id": "page-message",
        "role": "user",
        "parts": std::iter::once(json!({ "type": "text", "text": text })).chain(files).collect::<Vec<_>>(),
    })
}

#[laravel::test]
async fn the_files_joined_to_a_message_are_kept_and_read_by_the_model(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        text: vec!["Un pixel."],
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (project, conversation) = conversation_of(&user).await?;

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({ "messages": [message_with_files("Que montre ce schéma ?", 1)], "provider": "fake", "model": MODEL }))
        .await
        .assert_ok();

    let file = MessagePart::File {
        media_type: "image/png".to_string(),
        filename: Some("pixel-0.png".to_string()),
        url: PIXEL.to_string(),
    };
    let messages = conversation.messages().await?;
    assert_eq!(messages[0].text(), "Que montre ce schéma ?");
    assert_eq!(messages[0].parts.0[1], file);

    // The next message is sent without the files before it: the model reads them from the conversation.
    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({ "messages": [user_message("Que montre ce schéma ?"), user_message("Et ensuite ?")], "provider": "fake", "model": MODEL }))
        .await
        .assert_ok();

    let sent = &fake.streamed_requests()[1]["messages"][1]["content"];
    assert_eq!(sent[0], json!({ "type": "text", "text": "Que montre ce schéma ?" }));
    assert_eq!(sent[1]["image_url"]["url"], PIXEL);

    // The page gets the address of the file, not its bytes, and sends it back without the file being joined again.
    let file_url = format!("/conversations/{}/files/{}/1", conversation.id, messages[0].id);

    app.get(format!("/{}/chat/{}", project.id, conversation.id))
        .acting_as(&user)
        .await
        .assert_inertia()
        .equals("initialMessages.0.parts.1.type", "file")
        .equals("initialMessages.0.parts.1.mediaType", "image/png")
        .equals("initialMessages.0.parts.1.filename", "pixel-0.png")
        .equals("initialMessages.0.parts.1.url", file_url.as_str());

    app.get(&file_url)
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_header("content-type", "image/png");

    let page_message = json!({
        "id": "page-message",
        "role": "user",
        "parts": [
            { "type": "text", "text": "Et la suite ?" },
            { "type": "file", "mediaType": "image/png", "filename": "pixel-0.png", "url": file_url },
        ],
    });

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({ "messages": [page_message], "provider": "fake", "model": MODEL }))
        .await
        .assert_ok();

    assert_eq!(conversation.messages().await?[4].parts.len(), 1);

    Ok(())
}

#[laravel::test]
async fn a_joined_text_file_is_read_by_the_model_as_text(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        text: vec!["Deux mois."],
        ..Script::default()
    })
    .await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (_, conversation) = conversation_of(&user).await?;
    // "mois,total\njanv,12\nfévr,15\n", as a browser that gives no type to a CSV sends it.
    let csv = json!({
        "type": "file",
        "mediaType": "",
        "filename": "ventes.csv",
        "url": "data:application/octet-stream;base64,bW9pcyx0b3RhbApqYW52LDEyCmbDqXZyLDE1Cg==",
    });

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({
            "messages": [{ "id": "page-message", "role": "user", "parts": [{ "type": "text", "text": "Résume ce fichier." }, csv] }],
            "provider": "fake",
            "model": MODEL,
        }))
        .await
        .assert_ok();

    // The text of the file follows the one of the message, which the provider receives as one text.
    assert_eq!(
        fake.streamed_requests()[0]["messages"][1]["content"],
        "Résume ce fichier.\n\n<file name=\"ventes.csv\" type=\"application/octet-stream\">\nmois,total\njanv,12\nfévr,15\n\n</file>"
    );

    let message = &conversation.messages().await?[0];
    let downloaded = app
        .get(format!("/conversations/{}/files/{}/1", conversation.id, message.id))
        .acting_as(&user)
        .await;
    downloaded
        .assert_ok()
        .assert_header_contains("content-disposition", "ventes.csv");
    assert_eq!(downloaded.text(), "mois,total\njanv,12\nfévr,15\n");

    let other = User::factory().root().create().await?;
    app.get(format!("/conversations/{}/files/{}/1", conversation.id, message.id))
        .acting_as(&other)
        .await
        .assert_not_found();
    app.get(format!("/conversations/{}/files/{}/0", conversation.id, message.id))
        .acting_as(&user)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn a_message_joins_at_most_three_files(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script::default()).await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (_, conversation) = conversation_of(&user).await?;

    app.post(format!("/conversations/{}/chat", conversation.id))
        .acting_as(&user)
        .json(json!({ "messages": [message_with_files("Bonjour", 4)], "provider": "fake", "model": MODEL }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["messages"]);

    assert_eq!(conversation.messages().await?.len(), 0);

    Ok(())
}

#[laravel::test]
async fn the_agent_is_told_the_access_mode_the_user_chose(app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script::default()).await;
    fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (project, conversation) = conversation_of(&user).await?;
    let send = async |mode: Option<&str>| {
        app.post(format!("/conversations/{}/chat", conversation.id))
            .acting_as(&user)
            .json(json!({ "messages": [user_message("Bonjour")], "provider": "fake", "model": MODEL, "access_mode": mode }))
            .await
            .assert_ok();
    };

    send(None).await;
    send(Some("read-write")).await;

    // A read-only project keeps the agent to reads, and the agent is told why, to tell the user.
    let mut config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;

    update!(config { read_only: true }).await?;
    send(Some("read-write")).await;

    let system = |index: usize| {
        fake.streamed_requests()[index]["messages"][0]["content"]
            .as_str()
            .map(String::from)
            .unwrap_or_default()
    };
    assert!(system(0).contains("- Active mode: Read-only\n"));
    assert!(!system(0).contains("### Read-only project"));
    assert!(system(1).contains("- Active mode: Read-write"));
    assert!(system(2).contains("- Active mode: Read-only (the project is read-only)"));
    assert!(system(2).contains("### Read-only project"));

    Ok(())
}

#[laravel::test]
async fn the_user_renames_a_conversation(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let other = User::factory().root().create().await?;
    let (_, conversation) = conversation_of(&user).await?;
    let url = format!("/conversations/{}", conversation.id);

    app.post(&url)
        .acting_as(&user)
        .json(json!({ "title": "  Ventes de mars  " }))
        .await
        .assert_ok()
        .assert_json_path("conversation.title", "Ventes de mars");
    app.post(&url)
        .acting_as(&user)
        .json(json!({ "title": "ab" }))
        .await
        .assert_invalid(&["title"]);
    app.post(&url)
        .acting_as(&other)
        .json(json!({ "title": "Les miennes" }))
        .await
        .assert_not_found();

    let conversation = Conversation::find_or_fail(conversation.id).await?;
    assert_eq!(conversation.title.as_deref(), Some("Ventes de mars"));

    Ok(())
}

#[laravel::test]
async fn a_title_the_user_wrote_is_kept_when_the_model_writes_its_own(_app: Application) -> laravel::Result<()> {
    let fake = FakeModel::start(Script {
        title: "Ventes du mois",
        ..Script::default()
    })
    .await;
    let provider = fake.provider().await?;
    let user = User::factory().root().create().await?;
    let (_, mut conversation) = conversation_of(&user).await?;
    update!(conversation { title: None::<String> }).await?;
    let started = conversation.clone();
    update!(conversation {
        title: Some("Mon titre".to_string())
    })
    .await?;

    app::ai::title::generate(
        started,
        "Quelles sont les ventes ?".to_string(),
        provider,
        MODEL.to_string(),
    )
    .await?;

    let conversation = Conversation::find_or_fail(conversation.id).await?;
    assert_eq!(conversation.title.as_deref(), Some("Mon titre"));

    Ok(())
}

#[laravel::test]
async fn a_deleted_conversation_leaves_with_its_messages(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let other = User::factory().root().create().await?;
    let (_, conversation) = conversation_of(&user).await?;
    say(&conversation, Role::User, "Bonjour").await?;
    say(&conversation, Role::Assistant, "Bonjour !").await?;
    let url = format!("/conversations/{}", conversation.id);

    app.delete(&url).acting_as(&other).await.assert_not_found();
    app.delete(&url).acting_as(&user).await.assert_no_content();

    assert!(Conversation::find(conversation.id).await?.is_none());
    assert_eq!(
        ConversationMessage::query()
            .filter(ConversationMessage::conversation_id.eq(conversation.id))
            .count()
            .await?,
        0
    );

    Ok(())
}

#[laravel::test]
async fn the_search_reads_the_titles_and_the_text_of_the_messages(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let other = User::factory().root().create().await?;
    let (project, sales) = conversation_of(&user).await?;
    say(&sales, Role::User, "Combien de clients ont commandé en mars ?").await?;
    let discount = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: Some("Remises".to_string()),
    })
    .await?;
    say(&discount, Role::User, "Quels produits ont \"50%\" de remise ?").await?;
    let mut archived = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: Some("Clients archivés".to_string()),
    })
    .await?;
    update!(archived { is_archived: true }).await?;
    create!(Conversation {
        user_id: other.id,
        project_id: project.id,
        title: Some("Clients d'un autre".to_string()),
    })
    .await?;
    let tool = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: Some("Lecture".to_string()),
    })
    .await?;
    let mut read = ToolPart::new("ReadQuery", "call-1");
    read.state = ToolState::OutputAvailable;
    read.output = Some("[{\"name\": \"clients\"}]".to_string());
    create!(ConversationMessage {
        conversation_id: tool.id,
        role: Role::Assistant,
        parts: Json(vec![MessagePart::Tool(read)]),
    })
    .await?;
    let search = |text: &str| {
        app.get(format!(
            "/{}/conversations/search?search={}",
            project.id,
            urlencoding(text)
        ))
    };

    search("CLIENTS")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_count_at("data", 1)
        .assert_json_path("data.0.title", "Ventes")
        .assert_json_path("data.0.excerpt", "Combien de clients ont commandé en mars ?");
    search("\"50%\"")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_count_at("data", 1)
        .assert_json_path("data.0.title", "Remises");
    search("5%")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_count_at("data", 0);
    search("remises")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_count_at("data", 1)
        .assert_json_path("data.0.excerpt", Value::Null);

    Ok(())
}

fn urlencoding(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02X}")).collect()
}
