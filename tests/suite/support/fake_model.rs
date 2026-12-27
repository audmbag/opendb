//! A provider speaking the OpenAI API on the machine, answering what a test scripts: the models of opendb are reached
//! through genai, which the fake HTTP client of Laravel does not see.

use std::sync::{Arc, Mutex};

use app::models::{AiModel, Provider};
use laravel::db::Json;
use laravel::model::create;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// What the fake provider answers.
#[derive(Clone, Default)]
pub struct Script {
    /// The pieces of the streamed answer, one event each.
    pub text: Vec<&'static str>,
    pub reasoning: Vec<&'static str>,
    /// The answer to a request that is not streamed, such as the one writing the title.
    pub title: &'static str,
    /// A failure instead of the answer: its status and its body.
    pub failure: Option<(u16, &'static str)>,
    /// A tool the model calls first, with its arguments as JSON: the text comes once the tool answered.
    pub tool_call: Option<(&'static str, &'static str)>,
    /// The tools the model calls at once in a request that is not streamed, with their arguments as JSON: `title`
    /// comes once they answered.
    pub tool_calls: Vec<(&'static str, String)>,
    /// The streamed answer stays open after its text, as a long one still being written, until the caller leaves.
    pub unfinished: bool,
}

pub struct FakeModel {
    pub url: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

pub const MODEL: &str = "fake-model";

impl FakeModel {
    pub async fn start(script: Script) -> FakeModel {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let url = format!("http://{}/v1", listener.local_addr().expect("an address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&requests);

        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let script = script.clone();
                let received = Arc::clone(&received);

                tokio::spawn(async move {
                    let Some(body) = read_body(&mut socket).await else {
                        return;
                    };

                    if let Ok(mut requests) = received.lock() {
                        requests.push(body.clone());
                    }

                    let _ = socket.write_all(response(&script, &body).as_bytes()).await;

                    if script.unfinished && body["stream"] == true {
                        let _ = socket.read(&mut [0; 1]).await;
                    }

                    let _ = socket.shutdown().await;
                });
            }
        });

        FakeModel { url, requests }
    }

    /// The provider of the user reaching this fake, with its model offered in the chat.
    pub async fn provider(&self) -> laravel::Result<Provider> {
        create!(Provider {
            id: "fake",
            label: "Fake",
            api_key: Some("sk-fake".to_string()),
            api_url: Some(self.url.clone()),
            models: Some(Json(vec![AiModel {
                id: MODEL.to_string(),
                label: "Fake model".to_string(),
                context_window: None,
                modalities: Vec::new(),
                active: true,
            }])),
            custom_openai_compatible: true,
        })
        .await
    }

    /// The bodies of every request received.
    #[allow(dead_code)]
    pub fn requests(&self) -> Vec<Value> {
        self.requests
            .lock()
            .map(|requests| requests.clone())
            .unwrap_or_default()
    }

    /// The bodies of the requests received, the streamed ones only. The tasks of the agent outside the chat stream
    /// nothing, so some tests never read them.
    #[allow(dead_code)]
    pub fn streamed_requests(&self) -> Vec<Value> {
        self.requests
            .lock()
            .map(|requests| requests.iter().filter(|body| body["stream"] == true).cloned().collect())
            .unwrap_or_default()
    }
}

async fn read_body(socket: &mut tokio::net::TcpStream) -> Option<Value> {
    let mut received = Vec::new();
    let mut buffer = [0; 8192];

    loop {
        let read = socket.read(&mut buffer).await.ok()?;

        if read == 0 {
            return None;
        }

        received.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&received);

        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);

            if received.len() >= end + 4 + length {
                return serde_json::from_slice(&received[end + 4..end + 4 + length]).ok();
            }
        }
    }
}

fn response(script: &Script, body: &Value) -> String {
    if let Some((status, failure)) = script.failure {
        return format!(
            "HTTP/1.1 {status} Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{failure}",
            failure.len()
        );
    }

    let tool_answered = body["messages"]
        .as_array()
        .is_some_and(|messages| messages.iter().any(|message| message["role"] == "tool"));

    if body["stream"] != true && !script.tool_calls.is_empty() && !tool_answered {
        let calls: Vec<Value> = script
            .tool_calls
            .iter()
            .enumerate()
            .map(|(index, (name, arguments))| {
                json!({ "id": format!("call_{}", index + 1), "type": "function", "function": { "name": name, "arguments": arguments } })
            })
            .collect();
        let completion = json!({
            "id": "tools",
            "object": "chat.completion",
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": null, "tool_calls": calls }, "finish_reason": "tool_calls" }],
        })
        .to_string();

        return format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{completion}",
            completion.len()
        );
    }

    if body["stream"] != true {
        let completion = json!({
            "id": "title",
            "object": "chat.completion",
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": script.title }, "finish_reason": "stop" }],
        })
        .to_string();

        return format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{completion}",
            completion.len()
        );
    }

    let mut events = String::new();

    if let Some((name, arguments)) = script.tool_call.filter(|_| !tool_answered) {
        for delta in [
            json!({ "tool_calls": [{ "index": 0, "id": "call_1", "type": "function", "function": { "name": name, "arguments": "" } }] }),
            json!({ "tool_calls": [{ "index": 0, "function": { "arguments": arguments } }] }),
        ] {
            let chunk = json!({ "id": "answer", "object": "chat.completion.chunk", "choices": [{ "index": 0, "delta": delta }] });
            events.push_str(&format!("data: {chunk}\n\n"));
        }

        let end = json!({
            "id": "answer",
            "object": "chat.completion.chunk",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
        });
        events.push_str(&format!("data: {end}\n\ndata: [DONE]\n\n"));

        return format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}");
    }

    let deltas = script
        .reasoning
        .iter()
        .map(|reasoning| json!({ "reasoning_content": reasoning }))
        .chain(script.text.iter().map(|text| json!({ "content": text })));

    for delta in deltas {
        let chunk =
            json!({ "id": "answer", "object": "chat.completion.chunk", "choices": [{ "index": 0, "delta": delta }] });
        events.push_str(&format!("data: {chunk}\n\n"));
    }

    if script.unfinished {
        return format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}");
    }

    let end = json!({
        "id": "answer",
        "object": "chat.completion.chunk",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15 },
    });
    events.push_str(&format!("data: {end}\n\ndata: [DONE]\n\n"));

    format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}")
}
