//! SPEC-022, task 1: a local provider that speaks the OpenAI-compatible chat API, for the tests of the
//! sub-agents. It counts every request that reaches it, keeps their bodies and the keys they carried,
//! and answers from a script: a text, a call of a tool, an error status or a slow answer. A test that
//! says "zero new requests went out" reads `count()` before and after.
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

/// What the next request gets.
#[derive(Clone, Debug)]
pub enum Reply {
    /// A text answer that counts `tokens` in all.
    Text { text: String, tokens: u64 },
    /// A call of a tool, as a worker is asked to make.
    Tool {
        name: String,
        arguments: Value,
        tokens: u64,
    },
    /// An error status, as 429 (too many requests) or 503.
    Status(u16),
    /// An error status with a code of the provider, as `insufficient_quota`.
    Refuse { status: u16, code: String },
    /// A text answer after `millis` ms.
    Slow {
        text: String,
        tokens: u64,
        millis: u64,
    },
}

impl Reply {
    pub fn text(text: &str, tokens: u64) -> Self {
        Reply::Text {
            text: text.to_owned(),
            tokens,
        }
    }
    pub fn tool(name: &str, arguments: Value, tokens: u64) -> Self {
        Reply::Tool {
            name: name.to_owned(),
            arguments,
            tokens,
        }
    }
}

#[derive(Default)]
struct Seen {
    script: VecDeque<Reply>,
    fallback: Option<Reply>,
    bodies: Vec<Value>,
    keys: Vec<String>,
}

pub struct ProviderSim {
    /// The base address a provider is given as: `http://127.0.0.1:<port>/v1`.
    pub url: String,
    seen: Arc<Mutex<Seen>>,
    task: JoinHandle<()>,
}

impl ProviderSim {
    pub async fn start() -> Self {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let app = Router::new()
            .route("/v1/chat/completions", post(chat))
            .with_state(seen.clone());
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free port for the provider");
        let port = listener.local_addr().expect("an address").port();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        ProviderSim {
            url: format!("http://127.0.0.1:{port}/v1"),
            seen,
            task,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The answers of the next requests, in order.
    pub fn script(&self, replies: impl IntoIterator<Item = Reply>) {
        self.lock().script.extend(replies);
    }

    /// The answer once the script is used up (without it the provider answers `Status(500)`).
    pub fn fallback(&self, reply: Reply) {
        self.lock().fallback = Some(reply);
    }

    /// How many requests reached the provider.
    pub fn count(&self) -> usize {
        self.lock().bodies.len()
    }

    /// The bodies of the requests, as they came.
    pub fn requests(&self) -> Vec<Value> {
        self.lock().bodies.clone()
    }

    /// The `Authorization` header of every request.
    pub fn keys(&self) -> Vec<String> {
        self.lock().keys.clone()
    }
}

impl Drop for ProviderSim {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn chat(
    State(seen): State<Arc<Mutex<Seen>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let reply = {
        let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.keys.push(
            headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned(),
        );
        seen.bodies.push(body.clone());
        seen.script
            .pop_front()
            .or_else(|| seen.fallback.clone())
            .unwrap_or(Reply::Status(500))
    };
    let model = body["model"].as_str().unwrap_or("sim").to_owned();
    match reply {
        Reply::Status(code) => (
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({ "error": { "message": "the simulated provider refuses", "code": code } })),
        )
            .into_response(),
        Reply::Refuse { status, code } => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({ "error": { "message": "the simulated provider refuses", "code": code } })),
        )
            .into_response(),
        Reply::Text { text, tokens } => Json(completion(&model, &text, tokens)).into_response(),
        Reply::Slow {
            text,
            tokens,
            millis,
        } => {
            tokio::time::sleep(Duration::from_millis(millis)).await;
            Json(completion(&model, &text, tokens)).into_response()
        }
        Reply::Tool {
            name,
            arguments,
            tokens,
        } => Json(json!({
            "id": "sim-call",
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call-1",
                        "type": "function",
                        "function": { "name": name, "arguments": arguments.to_string() }
                    }]
                }
            }],
            "usage": usage(tokens)
        }))
        .into_response(),
    }
}

fn usage(tokens: u64) -> Value {
    json!({ "prompt_tokens": tokens / 2, "completion_tokens": tokens - tokens / 2, "total_tokens": tokens })
}

fn completion(model: &str, text: &str, tokens: u64) -> Value {
    json!({
        "id": "sim-text",
        "object": "chat.completion",
        "model": model,
        "choices": [{
            "index": 0,
            "finish_reason": "stop",
            "message": { "role": "assistant", "content": text }
        }],
        "usage": usage(tokens)
    })
}
