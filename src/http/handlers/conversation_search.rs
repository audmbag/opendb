//! The search of the user among their conversations of a project, by their title and by what was written in them.

use laravel::auth::Authenticated;
use laravel::db::col;
use laravel::http::Json;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{Conversation, ConversationMessage, Project, User};

/// The most conversations a search finds.
const LIMIT: usize = 20;

/// The characters shown around the search, on each side, in the passage of a message that contains it.
const EXCERPT_RADIUS: usize = 60;

#[laravel::query]
pub struct SearchQuery {
    #[default]
    #[validate(max_length(255))]
    pub search: String,
}

/// The conversations of the user in the project whose title or messages contain the search, the last changed first,
/// each with the passage of its first message around the search. Only the text of the messages is searched: what the
/// tools of the agent read in the database is not.
pub async fn index(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Query(query): Query<SearchQuery>,
) -> laravel::Result<Json<Value>> {
    let search = query.search.trim();

    if search.is_empty() {
        return Ok(Json(json!({ "data": [] })));
    }

    let conversations = Conversation::query()
        .filter(Conversation::user_id.eq(user.id))
        .filter(Conversation::project_id.eq(project.id))
        .filter(Conversation::is_archived.eq(false))
        .latest(Conversation::updated_at)
        .get()
        .await?;

    // The parts are kept in JSON, where a quote or a line break of the text is escaped: the search is too.
    let escaped = serde_json::to_string(search).unwrap_or_default();
    let in_parts = escaped.trim_matches('"');
    let messages = ConversationMessage::query()
        .filter(ConversationMessage::conversation_id.is_in(conversations.iter().map(|conversation| conversation.id)))
        .filter(col("parts").contains(in_parts))
        .order_by(ConversationMessage::id)
        .get()
        .await?;

    let lowercase_search = search.to_lowercase();
    let results: Vec<Value> = conversations
        .into_iter()
        .filter_map(|conversation| {
            let excerpt = messages
                .iter()
                .filter(|message| message.conversation_id == conversation.id)
                .find_map(|message| message.text().excerpt(search, EXCERPT_RADIUS));
            let title_matches = conversation
                .title
                .as_ref()
                .is_some_and(|title| title.to_lowercase().contains(&lowercase_search));

            (title_matches || excerpt.is_some()).then(|| {
                let mut result = json!(conversation);
                result["excerpt"] = json!(excerpt);
                result
            })
        })
        .take(LIMIT)
        .collect();

    Ok(Json(json!({ "data": results })))
}
