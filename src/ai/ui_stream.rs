//! An answer written in the UI message stream protocol of the AI SDK, which the chat of the page reads, while its parts
//! are kept to be saved.

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::models::{Approval, MessagePart, ToolPart, ToolState};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PartKind {
    Text,
    Reasoning,
}

impl PartKind {
    fn name(self) -> &'static str {
        match self {
            PartKind::Text => "text",
            PartKind::Reasoning => "reasoning",
        }
    }
}

/// The answer being streamed. The page may stop reading it: the answer goes on, and its parts are still kept.
pub struct UiStream {
    sender: UnboundedSender<String>,
    parts: Vec<MessagePart>,
    open: Option<PartKind>,
}

impl UiStream {
    pub fn new(sender: UnboundedSender<String>) -> Self {
        Self {
            sender,
            parts: Vec::new(),
            open: None,
        }
    }

    /// Send a chunk to the page, as an event of the stream. A page that stopped reading loses it.
    fn send(&self, chunk: Value) {
        let _ = self.sender.send(format!("data: {chunk}\n\n"));
    }

    pub fn start(&self) {
        self.send(json!({ "type": "start" }));
        self.start_step();
    }

    /// A call to the model: the answer takes one for each round of tool calls, and one for its final text.
    pub fn start_step(&self) {
        self.send(json!({ "type": "start-step" }));
    }

    pub fn finish_step(&mut self) {
        self.close();
        self.send(json!({ "type": "finish-step" }));
    }

    /// The model starts writing the arguments of a tool call: the chat shows the call at once.
    pub fn tool_input_start(&mut self, tool_call_id: &str, tool_name: &str) {
        if self.tool_part(tool_call_id).is_some() {
            return;
        }

        self.close();
        self.parts
            .push(MessagePart::Tool(ToolPart::new(tool_name, tool_call_id)));
        self.send(json!({ "type": "tool-input-start", "toolCallId": tool_call_id, "toolName": tool_name }));
    }

    /// The model called the tool with these arguments.
    pub fn tool_input_available(&mut self, tool_call_id: &str, tool_name: &str, input: &Value) {
        self.tool_input_start(tool_call_id, tool_name);

        if let Some(part) = self.tool_part(tool_call_id) {
            part.state = ToolState::InputAvailable;
            part.input = input.clone();
        }

        self.send(json!({
            "type": "tool-input-available",
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "input": input,
        }));
    }

    /// What the tool answered, as the model reads it.
    pub fn tool_output(&mut self, tool_call_id: &str, output: &str) {
        if let Some(part) = self.tool_part(tool_call_id) {
            part.state = ToolState::OutputAvailable;
            part.output = Some(output.to_owned());
        }

        self.send(json!({ "type": "tool-output-available", "toolCallId": tool_call_id, "output": output }));
    }

    /// The call waits for the user to approve it, for the reason given as a `{key, params}` the page translates.
    pub fn tool_approval_request(&mut self, tool_call_id: &str, reason: &str) {
        if let Some(part) = self.tool_part(tool_call_id) {
            part.state = ToolState::ApprovalRequested;
            part.approval = Some(Approval {
                id: tool_call_id.to_owned(),
                request_reason: Some(reason.to_owned()),
                approved: None,
            });
        }

        self.send(json!({
            "type": "tool-approval-request",
            "approvalId": tool_call_id,
            "toolCallId": tool_call_id,
            "reason": reason,
        }));
    }

    /// The user approved the call: it runs, and its answer follows.
    pub fn tool_approved(&mut self, tool_call_id: &str) {
        if let Some(approval) = self.tool_part(tool_call_id).and_then(|part| part.approval.as_mut()) {
            approval.approved = Some(true);
        }
    }

    /// The user rejected the call: it does not run.
    pub fn tool_denied(&mut self, tool_call_id: &str) {
        if let Some(part) = self.tool_part(tool_call_id) {
            part.state = ToolState::OutputDenied;

            if let Some(approval) = part.approval.as_mut() {
                approval.approved = Some(false);
            }
        }

        self.send(json!({ "type": "tool-output-denied", "toolCallId": tool_call_id }));
    }

    /// The tool gave no answer, like a call the user stopped.
    pub fn tool_error(&mut self, tool_call_id: &str, error_text: &str) {
        if let Some(part) = self.tool_part(tool_call_id) {
            part.state = ToolState::OutputError;
            part.error_text = Some(error_text.to_owned());
        }

        self.send(json!({ "type": "tool-output-error", "toolCallId": tool_call_id, "errorText": error_text }));
    }

    /// Go on with the parts of an answer that paused, which the page already shows.
    pub fn continue_from(&mut self, parts: Vec<MessagePart>) {
        self.parts = parts;
    }

    /// Whether a tool of the answer ran, or was answered, so that the answer is kept even if the provider fails after.
    pub fn has_run_tools(&self) -> bool {
        self.parts.iter().any(|part| {
            matches!(
                part,
                MessagePart::Tool(tool)
                    if matches!(tool.state, ToolState::OutputAvailable | ToolState::OutputError | ToolState::OutputDenied)
            )
        })
    }

    fn tool_part(&mut self, tool_call_id: &str) -> Option<&mut ToolPart> {
        self.parts.iter_mut().find_map(|part| match part {
            MessagePart::Tool(tool) if tool.tool_call_id == tool_call_id => Some(tool),
            _ => None,
        })
    }

    pub fn text(&mut self, delta: &str) {
        self.write(PartKind::Text, delta);
    }

    pub fn reasoning(&mut self, delta: &str) {
        self.write(PartKind::Reasoning, delta);
    }

    /// Add to the part being written, or start a new one when the model goes from reasoning to text or back.
    fn write(&mut self, kind: PartKind, delta: &str) {
        if delta.is_empty() {
            return;
        }

        if self.open != Some(kind) {
            self.close();
            self.open = Some(kind);
            self.parts.push(match kind {
                PartKind::Text => MessagePart::Text { text: String::new() },
                PartKind::Reasoning => MessagePart::Reasoning { text: String::new() },
            });
            self.send(json!({ "type": format!("{}-start", kind.name()), "id": self.part_id() }));
        }

        if let Some(MessagePart::Text { text } | MessagePart::Reasoning { text }) = self.parts.last_mut() {
            text.push_str(delta);
        }

        self.send(json!({ "type": format!("{}-delta", kind.name()), "id": self.part_id(), "delta": delta }));
    }

    fn part_id(&self) -> String {
        format!("part-{}", self.parts.len())
    }

    fn close(&mut self) {
        if let Some(kind) = self.open.take() {
            self.send(json!({ "type": format!("{}-end", kind.name()), "id": self.part_id() }));
        }
    }

    /// End the answer, naming the provider and the model that wrote it, as the chat shows under each answer.
    pub fn finish(&mut self, provider: &str, model: &str) {
        self.finish_step();
        self.send(json!({ "type": "data-provider", "id": "provider", "data": provider }));
        self.send(json!({ "type": "data-model", "id": "model", "data": model }));
        self.send(json!({ "type": "finish" }));
        self.done();
    }

    /// End the answer on a failure of the provider. The page stops reading at the error, so the message explaining it
    /// comes first: a `{key, params}` it translates, or none for a failure that stays masked.
    pub fn fail(&mut self, message: Option<Value>) {
        self.close();

        if let Some(message) = message {
            self.send(json!({ "type": "data-stream-error", "data": { "message": message }, "transient": true }));
        }

        self.send(json!({ "type": "error", "errorText": "The provider failed to answer." }));
        self.done();
    }

    fn done(&self) {
        let _ = self.sender.send("data: [DONE]\n\n".to_string());
    }

    /// The parts written, to be saved, without the tool calls the model had not finished writing. The stream stays
    /// open until it is dropped: the page reading it to its end finds the answer saved.
    pub fn take_parts(&mut self) -> Vec<MessagePart> {
        let mut parts = std::mem::take(&mut self.parts);

        parts.retain(|part| !matches!(part, MessagePart::Tool(tool) if tool.state == ToolState::InputStreaming));

        parts
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::*;

    #[test]
    fn the_reasoning_and_the_text_are_streamed_as_parts_of_their_own() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let mut stream = UiStream::new(sender);

        stream.start();
        stream.reasoning("Let me ");
        stream.reasoning("think.");
        stream.text("Hello");
        stream.finish("ollama", "qwen3.5:4b");

        let mut chunks = Vec::new();
        while let Ok(chunk) = receiver.try_recv() {
            chunks.push(chunk);
        }
        let event = |index: usize| -> Value {
            serde_json::from_str(chunks[index].trim().trim_start_matches("data: ")).unwrap_or_default()
        };

        assert_eq!(event(2), json!({ "type": "reasoning-start", "id": "part-1" }));
        assert_eq!(event(5), json!({ "type": "reasoning-end", "id": "part-1" }));
        assert_eq!(event(6), json!({ "type": "text-start", "id": "part-2" }));
        assert_eq!(chunks.last().map(String::as_str), Some("data: [DONE]\n\n"));
        assert_eq!(
            stream.take_parts(),
            [
                MessagePart::Reasoning {
                    text: "Let me think.".to_string()
                },
                MessagePart::Text {
                    text: "Hello".to_string()
                },
            ]
        );
    }
}
