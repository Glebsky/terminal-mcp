//! SPEC-022, task 1: the simulated provider answers as the script says and counts what reaches it.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test provider_sim`.

mod common;

use common::provider::{ProviderSim, Reply};
use serde_json::{Value, json};

async fn ask(url: &str, key: &str, model: &str) -> (u16, Value) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("an HTTP client");
    let body = json!({ "model": model, "messages": [{ "role": "user", "content": "ping-3c7a" }] });
    let answer = client
        .post(format!("{url}/chat/completions"))
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .expect("the provider answers");
    let status = answer.status().as_u16();
    let text = answer.text().await.expect("a body");
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[tokio::test]
async fn it_answers_from_its_script_counts_requests_and_keeps_what_came() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::text("first", 10), Reply::Status(429)]);
    sim.fallback(Reply::text("after", 4));

    let (status, first) = ask(&sim.url, "key-a", "model-a").await;
    assert_eq!(status, 200);
    assert_eq!(first["choices"][0]["message"]["content"], "first");
    assert_eq!(first["usage"]["total_tokens"], 10);
    assert_eq!(first["model"], "model-a");

    let (status, refused) = ask(&sim.url, "key-b", "model-b").await;
    assert_eq!(status, 429, "the scripted refusal: {refused}");

    let (status, later) = ask(&sim.url, "key-c", "model-c").await;
    assert_eq!(status, 200);
    assert_eq!(
        later["choices"][0]["message"]["content"], "after",
        "the fallback"
    );

    assert_eq!(
        sim.count(),
        3,
        "every request is counted, the refused one too"
    );
    assert_eq!(sim.keys(), ["Bearer key-a", "Bearer key-b", "Bearer key-c"]);
    let bodies = sim.requests();
    assert_eq!(bodies[1]["model"], "model-b");
    assert!(bodies[0].to_string().contains("ping-3c7a"));
}

#[tokio::test]
async fn it_answers_with_a_call_of_a_tool_as_a_worker_is_asked_to_make() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::tool("file_read", json!({ "path": "a.txt" }), 8)]);
    let (status, answer) = ask(&sim.url, "k", "m").await;
    assert_eq!(status, 200);
    let call = &answer["choices"][0]["message"]["tool_calls"][0]["function"];
    assert_eq!(call["name"], "file_read");
    let arguments: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(arguments["path"], "a.txt");
    assert_eq!(answer["choices"][0]["finish_reason"], "tool_calls");
}

#[tokio::test]
async fn without_a_script_it_refuses_and_still_counts() {
    let sim = ProviderSim::start().await;
    let (status, _) = ask(&sim.url, "k", "m").await;
    assert_eq!(status, 500);
    assert_eq!(sim.count(), 1);
}
