//! SPEC-022 task 5, FR-4, FR-17 and AC4: `agent_consult` is the tool of the coordinator only; without
//! the grant of the owner for the room the answer is `NO_GRANT`; after it the provider receives
//! exactly the text of the task; the setting "Subagents by API" can turn the tool off.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test subagents_consult`.

mod common;

use common::provider::{ProviderSim, Reply};
use common::*;
use serde_json::{Value, json};

const ASK: &str = "Which is safer here, a lock or a queue? ask-3f9a";

fn text(answer: &str) -> Reply {
    Reply::Text {
        text: answer.to_owned(),
        tokens: 20,
    }
}

/// AC4 (FR-4): not the coordinator is `DENIED`; no grant is `NO_GRANT` and nothing goes out; after
/// the grant the provider gets the text of the task and nothing of the room; the answer is a piece
/// of advice and a note that it is not a permission; a withdrawn grant is `NO_GRANT` again.
#[tokio::test]
async fn only_the_coordinator_asks_and_only_after_the_owner_allowed_it() {
    let sim = ProviderSim::start().await;
    sim.fallback(text("advice-7c1e"));
    let profile = Profile::new("consult");
    let tag = random_hex(6);
    let settings = [("SUBAGENTS", "on"), ("MCP_PROVIDER_KEYS_TAG", tag.as_str())];
    let mut s = profile.launch(T0, &settings, false).await;
    let coord = s.token("cs-coord").await;
    let worker = s.token("cs-worker").await;
    let key = format!("sk-test-{}", random_hex(24));
    let added = s
        .control(json!({ "type": "provider:set", "id": "alpha",
            "base_url": sim.url, "models": ["quick-1"], "key": key }))
        .await;
    assert_eq!(added["ok"], true, "provider:set: {}", shown(&added));

    let (room, code_coord, roles) = s.open_phrases("Goal goal-8d2b of the room", 1).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.call(&worker, "room_join", json!({ "code": roles[0] }))
        .await
        .expect("the member joins");

    let denied = s
        .call(
            &worker,
            "agent_consult",
            json!({ "text": ASK, "kind": "quick" }),
        )
        .await
        .expect_err("a member is not the coordinator");
    assert!(denied.contains("DENIED"), "{denied}");
    let none = s
        .call(
            &coord,
            "agent_consult",
            json!({ "text": ASK, "kind": "quick" }),
        )
        .await
        .expect_err("the owner has not allowed it");
    assert!(none.contains("NO_GRANT"), "{none}");
    assert_eq!(sim.count(), 0, "nothing went out without the grant");

    let granted = s
        .control(json!({ "type": "room:advisor", "room": room, "grant": true }))
        .await;
    assert_eq!(granted["ok"], true, "room:advisor: {}", shown(&granted));
    let said = s
        .call(
            &coord,
            "agent_consult",
            json!({ "text": ASK, "kind": "quick" }),
        )
        .await
        .expect("the coordinator asks");
    let said: Value = serde_json::from_str(&said).expect("JSON");
    assert_eq!(said["answer"], "advice-7c1e");
    assert!(
        said["note"]
            .as_str()
            .unwrap_or_default()
            .contains("not a permission")
    );
    assert!(!said.to_string().contains(&key));
    let seen = sim.requests();
    assert_eq!(seen.len(), 1, "one request");
    let body = seen[0].to_string();
    assert!(body.contains("ask-3f9a"), "the text of the task goes out");
    assert!(
        !body.contains("goal-8d2b"),
        "the goal of the room stays at home"
    );

    for bad in [json!(""), json!("x".repeat(8001))] {
        let refused = s
            .call(
                &coord,
                "agent_consult",
                json!({ "text": bad, "kind": "quick" }),
            )
            .await
            .expect_err("an empty or too long text");
        assert!(refused.contains("INVALID"), "{refused}");
    }
    assert_eq!(sim.count(), 1, "a refused text goes nowhere");

    let off = s
        .control(json!({ "type": "room:advisor_mode", "mode": "off" }))
        .await;
    assert_eq!(off["ok"], true, "room:advisor_mode: {}", shown(&off));
    let blocked = s
        .call(
            &coord,
            "agent_consult",
            json!({ "text": ASK, "kind": "quick" }),
        )
        .await
        .expect_err("the setting is off");
    assert!(blocked.contains("OFF"), "{blocked}");
    assert_eq!(sim.count(), 1, "the switch stops new requests");
    s.control(json!({ "type": "room:advisor_mode", "mode": "allowed" }))
        .await;

    s.control(json!({ "type": "room:advisor", "room": room, "grant": false }))
        .await;
    let again = s
        .call(
            &coord,
            "agent_consult",
            json!({ "text": ASK, "kind": "quick" }),
        )
        .await
        .expect_err("the grant was withdrawn");
    assert!(again.contains("NO_GRANT"), "{again}");

    // The grant is kept with the room: it survives a restart.
    s.control(json!({ "type": "room:advisor", "room": room, "grant": true }))
        .await;
    s.stop().await;
    let mut s = profile.launch(T0, &settings, false).await;
    let back = s.control(json!({ "type": "room:list" })).await;
    assert!(
        back.to_string().contains("\"advisor\":true"),
        "{}",
        shown(&back)
    );
    s.control(json!({ "type": "provider:remove", "id": "alpha" }))
        .await;
    s.stop().await;
}
