//! The conversations the user put away: archived from the sidebar, they leave its list and wait in the settings of
//! the project, where they are restored or deleted.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::db::{self, col};
use laravel::http::{Json, NoContent};
use laravel::model::update;
use laravel::prelude::*;
use laravel::str::{Ulid, Uuid};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ai::answers::Answers;
use crate::http::handlers::conversations::owned;
use crate::models::{Conversation, Project, User};

/// An archived conversation as the settings list it: archived when it was last changed.
#[derive(db::FromRow, Serialize)]
pub struct ArchivedConversation {
    pub id: Uuid,
    pub project_id: Ulid,
    pub title: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub messages_count: i64,
}

#[derive(Deserialize)]
pub struct ArchivedConversationKey {
    conversation: Uuid,
}

/// The conversations of the user archived in the project, the last archived first.
pub async fn index(project: Project, Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    Ok(Json(json!({ "data": archived_of(&project, &user).await? })))
}

/// The conversations of the user archived in the project, the last archived first, with their number of messages.
pub async fn archived_of(project: &Project, user: &User) -> laravel::Result<Vec<ArchivedConversation>> {
    let messages_count = db::table("conversation_messages")
        .select([col("*").count()])
        .filter(col("conversation_messages.conversation_id").eq(col("conversations.id")));

    let conversations: Vec<ArchivedConversation> = db::table("conversations")
        .select((
            "id",
            "project_id",
            "title",
            "created_at",
            "updated_at",
            messages_count.alias("messages_count"),
        ))
        .filter(col("user_id").eq(user.id))
        .filter(col("project_id").eq(project.id))
        .filter(col("is_archived").eq(true))
        .latest("updated_at")
        .get()
        .await?;

    Ok(conversations)
}

/// Archive the conversation, once the answer being written there, if any, is stopped and saved.
pub async fn store(
    conversation: Conversation,
    Authenticated(user): Authenticated<User>,
    answers: Inject<Answers>,
) -> laravel::Result<NoContent> {
    let mut conversation = owned(conversation, &user)?;

    answers.stop(conversation.id).await;
    update!(conversation { is_archived: true }).await?;

    Ok(NoContent)
}

/// Put the archived conversation back in the list of the sidebar.
pub async fn restore(
    project: Project,
    Params(key): Params<ArchivedConversationKey>,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<Json<Value>> {
    let mut conversation = archived(&project, &user, key.conversation).await?;

    update!(conversation { is_archived: false }).await?;

    Ok(Json(json!({ "conversation": conversation })))
}

/// Delete the archived conversation with its messages.
pub async fn destroy(
    project: Project,
    Params(key): Params<ArchivedConversationKey>,
    Authenticated(user): Authenticated<User>,
) -> laravel::Result<NoContent> {
    archived(&project, &user, key.conversation).await?.delete().await?;

    Ok(NoContent)
}

/// Delete every conversation of the user archived in the project, with their messages.
pub async fn destroy_all(project: Project, Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    let deleted = delete_archives(&project, &user).await?;

    Ok(Json(json!({ "deleted": deleted })))
}

/// Delete every conversation of the user archived in the project, and give how many.
pub async fn delete_archives(project: &Project, user: &User) -> laravel::Result<u64> {
    Conversation::query()
        .filter(Conversation::user_id.eq(user.id))
        .filter(Conversation::project_id.eq(project.id))
        .filter(Conversation::is_archived.eq(true))
        .delete()
        .await
}

/// A conversation of the user archived in the project: any other is unknown here.
pub async fn archived(project: &Project, user: &User, id: Uuid) -> laravel::Result<Conversation> {
    Conversation::query()
        .filter(Conversation::id.eq(id))
        .filter(Conversation::user_id.eq(user.id))
        .filter(Conversation::project_id.eq(project.id))
        .filter(Conversation::is_archived.eq(true))
        .first()
        .await?
        .ok_or_else(|| laravel::abort(404))
}
