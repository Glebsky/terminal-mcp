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

/// FR-17, AC14: in the setting With a confirmation each request of the advisor has a card with the text;
/// a no sends nothing, a yes sends it, and back in Allowed there is no card.
#[tokio::test]
async fn in_the_setting_with_a_confirmation_each_request_of_the_advisor_has_a_card() {
    use tokio::io::AsyncWriteExt;
    let sim = ProviderSim::start().await;
    sim.fallback(text("advice-c0f1"));
    let profile = Profile::new("consult-card");
    let tag = random_hex(6);
    let settings = [("SUBAGENTS", "on"), ("MCP_PROVIDER_KEYS_TAG", tag.as_str())];
    let mut s = profile.launch(T0, &settings, false).await;
    let coord = s.token("cc-coord").await;
    let key = format!("sk-test-{}", random_hex(24));
    let added = s
        .control(json!({ "type": "provider:set", "id": "alpha",
            "base_url": sim.url, "models": ["quick-1"], "key": key }))
        .await;
    assert_eq!(added["ok"], true, "provider:set: {}", shown(&added));
    let (room, code_coord, _) = s.open_phrases("Goal of the card room", 1).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.control(json!({ "type": "room:advisor", "room": room, "grant": true }))
        .await;
    let mode = s
        .control(json!({ "type": "room:advisor_mode", "mode": "confirm" }))
        .await;
    assert_eq!(mode["mode"], "confirm", "{}", shown(&mode));
    let listed = s.control(json!({ "type": "room:list" })).await;
    assert_eq!(listed["advisor_mode"], "confirm", "{}", shown(&listed));

    for (seq, decision, expect_sent) in [(100_u64, "deny", 0_usize), (101, "allow", 1)] {
        let call = s.call_task(
            &coord,
            seq,
            "agent_consult",
            json!({ "text": ASK, "kind": "quick" }),
        );
        let card = s.answer("approval:request", None).await;
        assert_eq!(card["tool"], "agent_consult", "{}", shown(&card));
        assert!(
            card["summary"]
                .as_str()
                .unwrap_or_default()
                .contains("ask-3f9a"),
            "{}",
            shown(&card)
        );
        let mut line =
            json!({ "type": "approval:response", "id": card["id"], "decision": decision })
                .to_string();
        line.push('\n');
        let stdin = s.stdin.as_mut().expect("the control pipe is open");
        stdin
            .write_all(line.as_bytes())
            .await
            .expect("the answer goes");
        stdin.flush().await.expect("the answer goes");
        let result = call.await.expect("the call ends");
        if decision == "deny" {
            let refused = result.expect_err("the owner said no");
            assert!(refused.contains("DENIED"), "{refused}");
        } else {
            let said: Value =
                serde_json::from_str(&result.expect("the owner said yes")).expect("JSON");
            assert_eq!(said["answer"], "advice-c0f1");
        }
        assert_eq!(sim.count(), expect_sent, "after {decision}");
    }

    s.control(json!({ "type": "room:advisor_mode", "mode": "allowed" }))
        .await;
    s.call(
        &coord,
        "agent_consult",
        json!({ "text": ASK, "kind": "quick" }),
    )
    .await
    .expect("no card in the setting Allowed");
    assert_eq!(sim.count(), 2);
    s.control(json!({ "type": "provider:remove", "id": "alpha" }))
        .await;
    s.stop().await;
}

/// FR-17, AC14: the setting Off ends a request of the advisor that is on its way.
#[tokio::test]
async fn the_setting_off_ends_a_request_of_the_advisor_that_is_on_its_way() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Slow {
        text: "late".to_owned(),
        tokens: 5,
        millis: 20_000,
    }]);
    let profile = Profile::new("consult-off");
    let tag = random_hex(6);
    let settings = [("SUBAGENTS", "on"), ("MCP_PROVIDER_KEYS_TAG", tag.as_str())];
    let mut s = profile.launch(T0, &settings, false).await;
    let coord = s.token("co-coord").await;
    let added = s
        .control(json!({ "type": "provider:set", "id": "alpha",
            "base_url": sim.url, "models": ["quick-1"], "key": format!("sk-test-{}", random_hex(24)) }))
        .await;
    assert_eq!(added["ok"], true, "provider:set: {}", shown(&added));
    let (room, code_coord, _) = s.open_phrases("Goal of the off room", 1).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.control(json!({ "type": "room:advisor", "room": room, "grant": true }))
        .await;
    let call = s.call_task(
        &coord,
        300,
        "agent_consult",
        json!({ "text": ASK, "kind": "quick" }),
    );
    for _ in 0..100 {
        if sim.count() == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(sim.count(), 1, "the request is on its way");
    s.control(json!({ "type": "room:advisor_mode", "mode": "off" }))
        .await;
    let ended = tokio::time::timeout(std::time::Duration::from_secs(8), call)
        .await
        .expect("the switch ends the request at once")
        .expect("the call task");
    let refused = ended.expect_err("the request was cut");
    assert!(refused.contains("OFF"), "{refused}");
    s.control(json!({ "type": "provider:remove", "id": "alpha" }))
        .await;
    s.stop().await;
}
