use app::models::{Conversation, ConversationMessage, DriverConfig, MessagePart, Project, Role, User};
use laravel::db::Json;
use laravel::model::{create, update};
use laravel::testing::prelude::*;

async fn conversation_in(project: &Project, user: &User, title: &str) -> laravel::Result<Conversation> {
    let conversation = create!(Conversation {
        user_id: user.id,
        project_id: project.id,
        title: Some(title.to_string()),
    })
    .await?;
    create!(ConversationMessage {
        conversation_id: conversation.id,
        role: Role::User,
        parts: Json(vec![MessagePart::Text {
            text: "Bonjour".to_string()
        }]),
    })
    .await?;

    Ok(conversation)
}

#[laravel::test]
async fn an_archived_conversation_leaves_the_sidebar_until_it_is_restored(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let project = Project::find_or_fail(config.project_id).await?;
    let conversation = conversation_in(&project, &user, "Ventes").await?;
    let archives = format!("/projects/{}/settings/archived-conversations", project.id);

    app.patch(format!("/conversations/{}/archive", conversation.id))
        .acting_as(&user)
        .await
        .assert_no_content();

    app.get(format!("/{}/conversations", project.id))
        .acting_as(&user)
        .await
        .assert_json_count_at("data", 0);
    app.get(format!("/{}/chat/{}", project.id, conversation.id))
        .acting_as(&user)
        .await
        .assert_not_found();
    app.get(&archives)
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_count_at("data", 1)
        .assert_json_path("data.0.title", "Ventes")
        .assert_json_path("data.0.messages_count", 1);

    app.patch(format!("{archives}/{}/restore", conversation.id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("conversation.is_archived", false);

    app.get(format!("/{}/conversations", project.id))
        .acting_as(&user)
        .await
        .assert_json_count_at("data", 1);
    app.get(&archives)
        .acting_as(&user)
        .await
        .assert_json_count_at("data", 0);

    Ok(())
}

#[laravel::test]
async fn the_archived_conversations_are_deleted_one_by_one_or_all_at_once(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let project = Project::find_or_fail(config.project_id).await?;
    let archives = format!("/projects/{}/settings/archived-conversations", project.id);
    let kept = conversation_in(&project, &user, "Gardée").await?;
    let mut archived = Vec::new();
    for title in ["Ventes", "Stocks", "Clients"] {
        let mut conversation = conversation_in(&project, &user, title).await?;
        update!(conversation { is_archived: true }).await?;
        archived.push(conversation);
    }

    // Only an archived conversation is deleted from the archives.
    app.delete(format!("{archives}/{}", kept.id))
        .acting_as(&user)
        .await
        .assert_not_found();
    app.delete(format!("{archives}/{}", archived[0].id))
        .acting_as(&user)
        .await
        .assert_no_content();
    app.delete(&archives)
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("deleted", 2);

    let left: Vec<String> = Conversation::query()
        .get()
        .await?
        .into_iter()
        .filter_map(|conversation| conversation.title)
        .collect();
    assert_eq!(left, ["Gardée"]);
    assert_eq!(ConversationMessage::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn nobody_else_reaches_the_archives_of_a_user(app: Application) -> laravel::Result<()> {
    let owner = User::factory().root().create().await?;
    let other = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let project = Project::find_or_fail(config.project_id).await?;
    let mut conversation = conversation_in(&project, &owner, "Ventes").await?;
    let archives = format!("/projects/{}/settings/archived-conversations", project.id);

    app.patch(format!("/conversations/{}/archive", conversation.id))
        .acting_as(&other)
        .await
        .assert_not_found();

    update!(conversation { is_archived: true }).await?;

    app.get(&archives)
        .acting_as(&other)
        .await
        .assert_json_count_at("data", 0);
    app.patch(format!("{archives}/{}/restore", conversation.id))
        .acting_as(&other)
        .await
        .assert_not_found();
    app.delete(format!("{archives}/{}", conversation.id))
        .acting_as(&other)
        .await
        .assert_not_found();
    app.delete(&archives)
        .acting_as(&other)
        .await
        .assert_json_path("deleted", 0);

    assert!(Conversation::find(conversation.id).await?.is_some());

    Ok(())
}
