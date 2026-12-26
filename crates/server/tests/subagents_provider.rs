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
