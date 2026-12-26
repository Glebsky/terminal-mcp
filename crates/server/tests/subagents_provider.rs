//! SPEC-022 task 2, FR-2 and AC2: the owner gives a provider in the shell (an address and a key);
//! the key lives in the Windows Credential Manager and nowhere else, and an agent sees only the
//! identifiers of the providers and their models.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test subagents_provider`.

mod common;

use common::*;
use serde_json::{Value, json};
use std::path::Path;

/// The name the server keeps a key under for this profile; the tag keeps the tests of one run
/// apart from each other and from the real keys of the owner.
fn target(tag: &str, id: &str) -> String {
    format!("MCP Terminal/provider/{tag}/{id}")
}

fn everything_under(folder: &Path, found: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            everything_under(&path, found);
        } else if let Ok(bytes) = std::fs::read(&path) {
            found.push((
                path.display().to_string(),
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
    }
}

fn set(id: &str, base_url: &str, key: &str) -> Value {
    json!({ "type": "provider:set", "id": id, "base_url": base_url,
            "models": ["quick-1", "review-1"], "key": key })
}

/// AC2 (FR-2): after a provider is added there is no key in the files of the profile, in the audit
/// log, in the error output, in the answers of the control pipe and the tools, or in the
/// environment of a command; the key is in the Credential Manager, the provider survives a
/// restart, and removing it forgets the key.
#[tokio::test]
async fn a_providers_key_is_in_the_credential_manager_and_nowhere_else() {
    let profile = Profile::new("provider");
    let tag = random_hex(6);
    let key = format!("sk-test-{}", random_hex(24));
    let settings = [("SUBAGENTS", "on"), ("MCP_PROVIDER_KEYS_TAG", tag.as_str())];
    let mut s = profile.launch(T0, &settings, false).await;
    let agent = s.token("pv-agent").await;

    let added = s.control(set("alpha", "http://127.0.0.1:9/v1", &key)).await;
    assert_eq!(added["ok"], true, "provider:set: {}", shown(&added));
    assert_eq!(added["provider"]["id"], "alpha");
    assert_eq!(added["provider"]["has_key"], true);
    assert!(
        !added.to_string().contains(&key),
        "the key is in the answer"
    );

    let kept = mcp_terminal_handles::credential::read(&target(&tag, "alpha"))
        .expect("the Credential Manager answers");
    assert_eq!(kept.as_deref(), Some(key.as_str()), "the key is kept there");

    // The agent sees the identifiers and the models, not the address and never the key.
    let seen = s
        .call(&agent, "agent_providers", json!({}))
        .await
        .expect("the agent lists the providers");
    let seen: Value = serde_json::from_str(&seen).expect("JSON");
    assert_eq!(seen["providers"][0]["id"], "alpha");
    assert_eq!(
        seen["providers"][0]["models"],
        json!(["quick-1", "review-1"])
    );
    assert!(seen["providers"][0].get("base_url").is_none());
    assert!(!seen.to_string().contains(&key));

    // A command the agent runs does not see the key in its environment.
    let env = s
        .call(
            &agent,
            "terminal_execute",
            json!({ "command": "set", "shell": "cmd" }),
        )
        .await
        .expect("the command runs");
    assert!(!env.contains(&key), "the key is in the environment");

    let listed = s.control(json!({ "type": "provider:list" })).await;
    assert_eq!(listed["providers"][0]["id"], "alpha");
    assert_eq!(listed["providers"][0]["has_key"], true);
    assert!(!listed.to_string().contains(&key));

    // After a restart the provider is still there, with its key.
    s.stop().await;
    let mut s = profile.launch(T0, &settings, false).await;
    let again = s.control(json!({ "type": "provider:list" })).await;
    assert_eq!(again["providers"][0]["id"], "alpha", "{}", shown(&again));
    assert_eq!(again["providers"][0]["has_key"], true);

    // Nothing on disk, in the log or in the error output holds the key.
    let mut files = Vec::new();
    everything_under(&profile.appdata, &mut files);
    assert!(
        files.iter().any(|(path, _)| path.contains("providers")),
        "the providers are kept in a file of their own"
    );
    for (path, content) in &files {
        assert!(!content.contains(&key), "the key is on disk in {path}");
    }
    assert!(
        !profile.audit_text().contains(&key),
        "the key is in the audit log"
    );
    assert!(!s.errors().contains(&key), "the key is in the error output");

    // Removing the provider forgets the key.
    let removed = s
        .control(json!({ "type": "provider:remove", "id": "alpha" }))
        .await;
    assert_eq!(removed["ok"], true, "{}", shown(&removed));
    let gone = mcp_terminal_handles::credential::read(&target(&tag, "alpha")).expect("answers");
    assert_eq!(gone, None, "the key is forgotten with the provider");
    let empty = s.control(json!({ "type": "provider:list" })).await;
    assert_eq!(empty["providers"], json!([]));
    s.stop().await;
}

/// FR-2: only the owner, in the shell, gives providers; a wrong address, name or key is refused
/// and nothing is kept; the tool exists only with `SUBAGENTS=on`.
#[tokio::test]
async fn a_provider_is_given_only_whole_and_the_tool_exists_only_when_the_setting_is_on() {
    let profile = Profile::new("provider-bad");
    let tag = random_hex(6);
    let settings = [("SUBAGENTS", "on"), ("MCP_PROVIDER_KEYS_TAG", tag.as_str())];
    let mut s = profile.launch(T0, &settings, false).await;
    let agent = s.token("pvb-agent").await;
    for (what, frame) in [
        (
            "a plain address that is not this computer",
            set("beta", "http://example.com/v1", "sk-x"),
        ),
        (
            "a name with a space",
            set("be ta", "https://api.example.com/v1", "sk-x"),
        ),
        (
            "an empty key",
            set("beta", "https://api.example.com/v1", ""),
        ),
        (
            "an address that is no address",
            set("beta", "not a url", "sk-x"),
        ),
    ] {
        let answer = s.control(frame).await;
        assert_eq!(answer["ok"], false, "{what}: {}", shown(&answer));
        assert_eq!(answer["error"], "INVALID", "{what}");
    }
    let listed = s.control(json!({ "type": "provider:list" })).await;
    assert_eq!(listed["providers"], json!([]), "nothing was kept");
    assert_eq!(
        mcp_terminal_handles::credential::read(&target(&tag, "beta")).expect("answers"),
        None
    );
    let tools = s.tools_list_raw(&agent.secret).await;
    assert!(tools.contains("agent_providers"));
    s.stop().await;

    // Without the setting the tool is not offered and the call is refused.
    let mut s = profile.launch(T0, &[], false).await;
    let tools = s.tools_list_raw(&agent.secret).await;
    assert!(
        !tools.contains("agent_providers"),
        "the tool is off by default"
    );
    let refused = s
        .rpc_raw(
            &agent.secret,
            901,
            "tools/call",
            json!({ "name": "agent_providers", "arguments": {} }),
        )
        .await;
    assert!(
        refused.contains("\"error\""),
        "the call is refused: {refused}"
    );
    s.stop().await;
}

/// FR-13 and FR-15: the owner marks what a model is for and whether it calls tools, and limits the
/// requests of a service and the answers of all rooms; the settings survive a restart, a wrong one
/// is refused whole, and an agent sees none of them.
#[tokio::test]
async fn the_owner_marks_models_and_sets_limits_that_survive_a_restart() {
    let profile = Profile::new("provider-marks");
    let tag = random_hex(6);
    let settings = [("SUBAGENTS", "on"), ("MCP_PROVIDER_KEYS_TAG", tag.as_str())];
    let mut s = profile.launch(T0, &settings, false).await;
    let agent = s.token("pvm-agent").await;
    let marked =
        json!(["plain", { "name": "think", "kinds": ["review", "quick"], "tools": false }]);
    let frame = |models: Value, rpm: Value| {
        json!({ "type": "provider:set", "id": "gamma", "base_url": "http://127.0.0.1:9/v1",
                "models": models, "key": "sk-marks-test", "rpm": rpm, "rph": 40 })
    };
    for (what, bad) in [
        (
            "an unknown kind",
            frame(json!([{ "name": "a", "kinds": ["magic"] }]), json!(2)),
        ),
        (
            "tools that are no yes or no",
            frame(json!([{ "name": "a", "tools": "yes" }]), json!(2)),
        ),
        (
            "a model twice",
            frame(json!(["a", { "name": "a" }]), json!(2)),
        ),
        ("a negative limit", frame(marked.clone(), json!(-1))),
        ("a limit that is text", frame(marked.clone(), json!("2"))),
    ] {
        let answer = s.control(bad).await;
        assert_eq!(answer["error"], "INVALID", "{what}: {}", shown(&answer));
    }
    let added = s.control(frame(marked.clone(), json!(2))).await;
    assert_eq!(added["ok"], true, "{}", shown(&added));
    let bad = s
        .control(json!({ "type": "provider:limits", "answers_per_hour": -5 }))
        .await;
    assert_eq!(bad["error"], "INVALID", "{}", shown(&bad));
    let limited = s
        .control(json!({ "type": "provider:limits", "answers_per_hour": 7 }))
        .await;
    assert_eq!(limited["ok"], true, "{}", shown(&limited));
    s.stop().await;

    let mut s = profile.launch(T0, &settings, false).await;
    let listed = s.control(json!({ "type": "provider:list" })).await;
    assert_eq!(listed["answers_per_hour"], 7, "{}", shown(&listed));
    let row = &listed["providers"][0];
    assert_eq!(row["models"], marked);
    assert_eq!((&row["rpm"], &row["rph"]), (&json!(2), &json!(40)));
    let seen = s
        .call(&agent, "agent_providers", json!({}))
        .await
        .expect("the agent lists the providers");
    assert_eq!(
        serde_json::from_str::<Value>(&seen).expect("JSON"),
        json!({ "providers": [{ "id": "gamma", "models": ["plain", "think"] }] })
    );
    let removed = s
        .control(json!({ "type": "provider:remove", "id": "gamma" }))
        .await;
    assert_eq!(removed["ok"], true);
    s.stop().await;
}

/// The largest provider the owner may give reaches the server whole: a longer line of the control
/// pipe is dropped without an answer.
#[tokio::test]
async fn a_provider_with_the_most_models_fits_the_control_pipe() {
    let profile = Profile::new("provider-big");
    let tag = random_hex(6);
    let settings = [("SUBAGENTS", "on"), ("MCP_PROVIDER_KEYS_TAG", tag.as_str())];
    let mut s = profile.launch(T0, &settings, false).await;
    let models: Vec<Value> = (0..32)
        .map(|i| {
            json!({ "name": format!("{i:0>100}"), "kinds": ["quick", "review", "writing"],
                    "tools": false })
        })
        .collect();
    let mut frame = set("big", "http://127.0.0.1:9/v1", &"k".repeat(2560));
    frame["models"] = json!(models);
    let added = s.control(frame).await;
    assert_eq!(added["ok"], true, "{}", shown(&added));
    let removed = s
        .control(json!({ "type": "provider:remove", "id": "big" }))
        .await;
    assert_eq!(removed["ok"], true);
    s.stop().await;
}

/// SPEC-022 FR-3, FR-12: the limits of the owner and the spending are on the card of the room and
/// survive a restart; without subagents the card has neither.
#[tokio::test]
async fn the_limits_of_a_room_are_on_its_card_and_survive_a_restart() {
    let profile = Profile::new("spend");
    let tag = random_hex(6);
    let settings = [("SUBAGENTS", "on"), ("MCP_PROVIDER_KEYS_TAG", tag.as_str())];
    let mut s = profile.launch(T0, &settings, false).await;
    let (room, _, _) = s.open_phrases("spend", 1).await;
    let list = json!({ "type": "room:list" });
    let card = s.control(list.clone()).await["rooms"][0]["spend"].clone();
    assert_eq!(card["calls"], 0);
    assert_eq!(card["left"]["calls"], Value::Null, "no limit by default");
    assert_eq!(card["workers_at_once"], 3);
    let given =
        json!({ "type": "room:limits", "room": room, "calls": 5, "tokens": 1000, "workers": 2 });
    assert_eq!(s.control(given).await["ok"], true);
    let wrong = json!({ "type": "room:limits", "room": room, "calls": -5 });
    assert_eq!(s.control(wrong).await["error"], "INVALID");
    s.stop().await;

    let mut s = profile.launch(T0, &settings, false).await;
    let card = s.control(list.clone()).await["rooms"][0]["spend"].clone();
    assert_eq!(card["left"]["calls"], 5);
    assert_eq!(card["limits"]["tokens"], 1000);
    assert_eq!(card["workers_at_once"], 2);
    s.stop().await;

    let mut s = profile.launch(T0, &[], false).await;
    assert!(s.control(list).await["rooms"][0].get("spend").is_none());
    let off = json!({ "type": "room:limits", "room": room, "calls": 1 });
    assert_eq!(s.control(off).await["error"], "OFF");
    s.stop().await;
}
