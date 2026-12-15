//! The trace of every call of an external agent, in `storage/logs/mcp.log`: who, on which project, with what.

use std::time::Duration;

use laravel::time::Dates;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::config::mcp::Mcp;
use crate::mcp::McpSession;

pub struct ToolCall<'a> {
    pub tool: &'a str,
    pub arguments: &'a Value,
    pub duration: Duration,
    pub failed: bool,
}

/// Add the call to the journal. A journal that can't be written never fails the call.
pub async fn record(session: &McpSession, call: ToolCall<'_>) {
    let line = json!({
        "time": laravel::now().format("%Y-%m-%dT%H:%M:%SZ"),
        "token": session.token.id,
        "user": session.user.name,
        "project": session.project.key(),
        "tool": call.tool,
        "arguments": call.arguments,
        "duration_ms": call.duration.as_millis(),
        "failed": call.failed,
    });

    if let Err(error) = append(format!("{line}\n")).await {
        tracing::warn!(%error, "the call of an MCP tool could not be written to mcp.log");
    }
}

async fn append(line: String) -> std::io::Result<()> {
    let path = laravel::config().section::<Mcp>().log();

    if let Some(directory) = path.parent() {
        tokio::fs::create_dir_all(directory).await?;
    }

    let mut journal = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;

    journal.write_all(line.as_bytes()).await?;
    // A tokio file hands the bytes to a thread of its own: without a flush, the answer may leave before they are written.
    journal.flush().await
}
