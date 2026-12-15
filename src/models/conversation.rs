use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use genai::chat::ChatMessage;
use laravel::db::Json;
use laravel::model::model;
use laravel::prelude::*;
use laravel::str::{Ulid, Uuid};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::User;

/// A conversation of a user with the agent of a project. Nobody else reads it, whoever reaches the project.
#[model]
pub struct Conversation {
    pub id: Uuid,
    pub user_id: u64,
    pub project_id: Ulid,
    /// None while the model writes it, just after the conversation starts.
    pub title: Option<String>,
    #[default]
    pub is_archived: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Conversation {
    pub fn belongs_to(&self, user: &User) -> bool {
        self.user_id == user.id
    }

    /// The messages in the order they were written.
    pub async fn messages(&self) -> laravel::Result<Vec<ConversationMessage>> {
        ConversationMessage::query()
            .filter(ConversationMessage::conversation_id.eq(self.id))
            .order_by(ConversationMessage::id)
            .get()
            .await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

/// How an answer of the agent ended. An answer the provider failed to finish is not kept: the user asks it again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    #[default]
    Completed,
    /// The user stopped the answer: it keeps what was written until then.
    Cancelled,
    /// The answer waits for the user to approve or reject some of its tool calls, and goes on once they decide.
    Paused,
}

/// A part of a message, saved as the chat of the page reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum MessagePart {
    Text {
        text: String,
    },
    /// What the model thought before answering, when its provider tells it.
    Reasoning {
        text: String,
    },
    /// A file the user joined to their message, its bytes in a `data:` URL.
    File {
        #[serde(rename = "mediaType")]
        media_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filename: Option<String>,
        url: String,
    },
    /// A call of a tool of the agent, saved as the chat reads it: its type is `tool-` followed by the name of the tool.
    #[serde(untagged)]
    Tool(ToolPart),
}

/// A call of a tool, with the arguments the model gave it and what the tool answered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPart {
    #[serde(rename = "type")]
    pub kind: String,
    pub tool_call_id: String,
    pub state: ToolState,
    #[serde(default)]
    pub input: Value,
    /// The text the tool answered, the reason it failed included, as the model read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Why the call has no answer, like a call the user stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
    /// The approval the call waits for, or waited for, before it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
}

/// The approval of a tool call asked to the user, as the AI SDK names it: its id is the one of the call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    /// Why the call needs an approval: a `{key, params}` the page translates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_reason: Option<String>,
    /// What the user decided, once they did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<bool>,
}

impl ToolPart {
    pub fn new(tool_name: &str, tool_call_id: &str) -> Self {
        Self {
            kind: format!("tool-{tool_name}"),
            tool_call_id: tool_call_id.to_owned(),
            state: ToolState::InputStreaming,
            input: Value::Null,
            output: None,
            error_text: None,
            approval: None,
        }
    }

    pub fn tool_name(&self) -> &str {
        self.kind.strip_prefix("tool-").unwrap_or(&self.kind)
    }
}

/// Where a call of a tool stands, as the AI SDK names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolState {
    /// The model is still writing its arguments.
    InputStreaming,
    InputAvailable,
    /// The call waits for the user to approve it.
    ApprovalRequested,
    OutputAvailable,
    OutputError,
    /// The user rejected the call: it did not run.
    OutputDenied,
}

impl MessagePart {
    /// The bytes of a joined file, in Base64, when its URL holds them.
    pub fn base64_content(&self) -> Option<&str> {
        match self {
            MessagePart::File { url, .. } => url.strip_prefix("data:")?.split_once(";base64,").map(|(_, data)| data),
            _ => None,
        }
    }

    /// The bytes of a joined file, when its URL holds them.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        STANDARD.decode(self.base64_content()?).ok()
    }

    /// The content of a joined file that is text, such as a CSV, a JSON or a SQL script: a model reads it better as
    /// text, and some providers refuse or skip a file that is not an image.
    pub fn text_content(&self) -> Option<String> {
        let MessagePart::File {
            media_type, filename, ..
        } = self
        else {
            return None;
        };
        let extension = filename
            .as_deref()
            .and_then(|filename| filename.rsplit_once('.'))
            .map(|(_, extension)| extension.to_ascii_lowercase());

        if !is_text_type(media_type)
            && !extension.is_some_and(|extension| TEXT_EXTENSIONS.contains(&extension.as_str()))
        {
            return None;
        }

        String::from_utf8(self.bytes()?).ok()
    }
}

/// The extensions of the text files a browser may give without a text type, like `application/octet-stream` or none.
const TEXT_EXTENSIONS: [&str; 15] = [
    "csv", "tsv", "txt", "md", "json", "jsonl", "ndjson", "sql", "xml", "yaml", "yml", "toml", "ini", "log", "env",
];

fn is_text_type(media_type: &str) -> bool {
    let media_type = media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    media_type.starts_with("text/")
        || media_type.ends_with("+json")
        || media_type.ends_with("+xml")
        || [
            "application/json",
            "application/xml",
            "application/sql",
            "application/x-sql",
            "application/yaml",
            "application/x-yaml",
            "application/csv",
            "application/x-ndjson",
            "application/toml",
        ]
        .contains(&media_type.as_str())
}

/// The tokens an answer cost, when the provider tells them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: Option<i32>,
    pub output_tokens: Option<i32>,
}

#[model]
pub struct ConversationMessage {
    pub id: u64,
    pub conversation_id: Uuid,
    pub role: Role,
    pub parts: Json<Vec<MessagePart>>,
    #[default]
    pub status: MessageStatus,
    /// The provider and the model that wrote an answer of the agent.
    pub provider: Option<String>,
    pub model: Option<String>,
    pub usage: Option<Json<TokenUsage>>,
    /// The messages of the answer as its provider wrote them, kept while the answer waits for an approval, so that it
    /// goes on with what each provider needs to see again, such as the thought signatures of Gemini.
    pub replay: Option<Json<Vec<ChatMessage>>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ConversationMessage {
    /// The text of the message, its parts written one after the other.
    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text } => Some(text.as_str()),
                MessagePart::Reasoning { .. } | MessagePart::File { .. } | MessagePart::Tool(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}
