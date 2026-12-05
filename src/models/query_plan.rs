use laravel::db::Json;
use laravel::model::model;
use laravel::str::{Ulid, Uuid};
use laravel::time::Timestamp;
use serde_json::{Map, Value};

/// The normalized execution plan of a query, frozen when the agent asked for it.
#[model]
pub struct QueryPlan {
    pub id: Ulid,
    /// None for a plan asked outside of a conversation, which no later plan is compared to.
    pub conversation_id: Option<Uuid>,
    pub project_id: Ulid,
    /// The fingerprint of the query, to find its previous plans in the conversation.
    pub fingerprint: String,
    pub payload: Json<Value>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl QueryPlan {
    /// The last plan of the same query in the conversation, if there is one.
    pub async fn latest(conversation_id: Uuid, fingerprint: &str) -> laravel::Result<Option<Self>> {
        Self::query()
            .filter(Self::conversation_id.eq(conversation_id) & Self::fingerprint.eq(fingerprint))
            .latest(Self::created_at)
            .order_by(Self::id.desc())
            .first()
            .await
    }

    /// A plan of the conversation: a plan of another conversation is never given.
    pub async fn of_conversation(conversation_id: Uuid, id: Ulid) -> laravel::Result<Option<Self>> {
        Self::query()
            .filter(Self::conversation_id.eq(conversation_id) & Self::id.eq(id))
            .first()
            .await
    }

    /// The plan as the page shows it: its id, its date and its fingerprint with the normalized plan.
    pub fn normalized(&self) -> Value {
        let mut normalized = Map::new();

        normalized.insert("planId".to_owned(), Value::String(self.id.to_string()));
        normalized.insert(
            "createdAt".to_owned(),
            serde_json::to_value(self.created_at).unwrap_or(Value::Null),
        );
        normalized.insert("fingerprint".to_owned(), Value::String(self.fingerprint.clone()));

        if let Value::Object(payload) = &*self.payload {
            normalized.extend(payload.clone());
        }

        Value::Object(normalized)
    }
}
