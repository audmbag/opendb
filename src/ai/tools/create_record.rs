//! The values the user submits in the form of a CreateRecord call, kept until they approve the call: the agent writes
//! the row with them, never with values it made up.

use laravel::str::Uuid;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// How many hours the values wait for the call to be approved.
pub const SUBMISSION_HOURS: i64 = 1;

/// The values the user submitted for a call, checked and written as the database expects them.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Submission {
    pub table: String,
    pub values: Map<String, Value>,
}

/// The key of the values submitted for a call: the conversation names it too, since a provider may number its calls
/// the same way in every answer.
pub fn submission_key(conversation_id: Uuid, tool_call_id: &str) -> String {
    format!("form-submission:{conversation_id}:{tool_call_id}")
}
