use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// The place of opendb where a model was used, shown in the usage settings: a key of `ai.features` in
/// lang/{locale}.json.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum AiFeature {
    /// The agent of the chat of a project.
    Conversation,
    /// The title of a new conversation.
    ConversationTitle,
    /// A query the console of Tables writes from what the user asks.
    QueryWriter,
    /// The review of a statement of the SQL editor: fix, explain or optimize.
    QueryReviewer,
    /// The assistant of the table designer.
    TableDesign,
    /// The assistant of the schema, in the ERD.
    SchemaDesign,
    /// A quick question about a table, in its panel of Tables.
    TableChat,
    /// The filters of the grid, from a sentence of the user.
    TableFilter,
    /// What a table holds and what looks wrong in its data.
    TableInsights,
    /// The indexes that would speed up the view of a table.
    TableIndexes,
}

impl AiFeature {
    /// The feature a stored value names, `other` for one opendb no longer has.
    pub fn key_of(value: &str) -> &'static str {
        match value {
            "conversation" => "conversation",
            "conversation_title" => "conversation_title",
            "query_writer" => "query_writer",
            "query_reviewer" => "query_reviewer",
            "table_design" => "table_design",
            "schema_design" => "schema_design",
            "table_chat" => "table_chat",
            "table_filter" => "table_filter",
            "table_insights" => "table_insights",
            "table_indexes" => "table_indexes",
            _ => "other",
        }
    }
}

/// A call to a model: who answered, for which feature, the tokens it used and how long it took, in milliseconds. The
/// calls of one answer share its `invocation_id`.
#[model]
pub struct UsageRecord {
    pub id: u64,
    pub provider: String,
    pub model: String,
    pub feature: AiFeature,
    pub invocation_id: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_input_tokens: i64,
    pub cache_write_input_tokens: i64,
    pub reasoning_tokens: i64,
    pub duration: Option<i64>,
    pub failed: bool,
    pub created_at: Timestamp,
}
