//! An answer written in the UI message stream protocol of the AI SDK, which the chat of the page reads, while its parts
//! are kept to be saved.

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::models::MessagePart;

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
        self.send(json!({ "type": "start-step" }));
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
        self.close();
        self.send(json!({ "type": "finish-step" }));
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

    /// The parts written, to be saved. The stream stays open until it is dropped: the page reading it to its end
    /// finds the answer saved.
    pub fn take_parts(&mut self) -> Vec<MessagePart> {
        std::mem::take(&mut self.parts)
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
