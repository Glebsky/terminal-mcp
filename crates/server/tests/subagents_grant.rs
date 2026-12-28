//! SPEC-022 task 6, FR-5, FR-16, FR-18: the grant of a worker. A coordinator only proposes it, the
//! owner confirms it (at the proposed level or a lower one) or gives one without a proposal; the
//! folder is one concrete project folder, anything else is `FOLDER_DENIED`; the grant lives in its
//! room, is kept over a restart and goes with the room.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test subagents_grant`.

mod common;

use common::provider::ProviderSim;
use common::*;
use serde_json::{Value, json};

fn card(list: &Value, room: u64) -> Value {
    list["rooms"]
        .as_array()
        .and_then(|rooms| rooms.iter().find(|r| r["room"] == room))
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn the_coordinator_proposes_and_only_the_owner_grants() {
    let sim = ProviderSim::start().await;
    let profile = Profile::new("grant");
    let home = profile.root.join("home");
    let proj = profile.root.join("proj");
    let other = profile.root.join("other");
    for dir in [
        home.join("Desktop"),
        proj.clone(),
        other.clone(),
        profile.appdata.join("MCP Terminal Data").join("inner"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let path = |p: &std::path::Path| p.to_string_lossy().into_owned();
    let tag = random_hex(6);
    let home_text = path(&home);
    let settings = [
        ("SUBAGENTS", "on"),
        ("MCP_PROVIDER_KEYS_TAG", tag.as_str()),
        ("USERPROFILE", home_text.as_str()),
    ];
    let mut s = profile.launch(T0, &settings, false).await;
    let coord = s.token("gr-coord").await;
    let member = s.token("gr-member").await;
    let key = format!("sk-test-{}", random_hex(24));
    let added = s
        .control(json!({ "type": "provider:set", "id": "alpha",
            "base_url": sim.url, "models": ["quick-1"], "key": key }))
        .await;
    assert_eq!(added["ok"], true, "provider:set: {}", shown(&added));
    let (room, code_coord, roles) = s.open_phrases("Goal of the grant room", 1).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.call(&member, "room_join", json!({ "code": roles[0] }))
        .await
        .expect("the member joins");

    let ask = |folder: &std::path::Path, access: &str| json!({ "service": "alpha", "model": "quick-1", "folder": path(folder), "access": access });

    // Only the coordinator proposes.
    let denied = s
        .call(&member, "agent_grant", ask(&proj, "write"))
        .await
        .expect_err("a member is not the coordinator");
    assert!(denied.contains("DENIED"), "{denied}");

    // FR-16: not a concrete project folder.
    for (folder, why) in [
        (home.clone(), "the profile"),
        (home.join("Desktop"), "the Desktop"),
        (profile.root.clone(), "a folder above the profile"),
        (
            profile.appdata.join("MCP Terminal Data").join("inner"),
            "the data of the server",
        ),
        (profile.root.join("missing"), "a folder that is not there"),
        (profile.base.clone(), "outside the allowed area"),
    ] {
        let refused = s
            .call(&coord, "agent_grant", ask(&folder, "read"))
            .await
            .expect_err(why);
        assert!(refused.contains("FOLDER_DENIED"), "{why}: {refused}");
    }
    let relative = s
        .call(
            &coord,
            "agent_grant",
            json!({ "service": "alpha", "model": "quick-1", "folder": "proj" }),
        )
        .await
        .expect_err("a relative folder");
    assert!(relative.contains("FOLDER_DENIED"), "{relative}");

    // The provider and the model are ones the owner gave.
    let unknown = s
        .call(
            &coord,
            "agent_grant",
            json!({ "service": "alpha", "model": "big-9", "folder": path(&proj) }),
        )
        .await
        .expect_err("a model the owner did not give");
    assert!(unknown.contains("NO_SERVICE"), "{unknown}");
    let bad_level = s
        .call(&coord, "agent_grant", ask(&proj, "admin"))
        .await
        .expect_err("no such level");
    assert!(bad_level.contains("INVALID"), "{bad_level}");

    // A proposal grants nothing.
    let proposed = s
        .call(&coord, "agent_grant", ask(&proj, "write"))
        .await
        .expect("the coordinator proposes");
    let proposed: Value = serde_json::from_str(&proposed).expect("JSON");
    let proposal = proposed["proposal"].as_u64().expect("a number");
    let list = s.control(json!({ "type": "room:list" })).await;
    let grants = card(&list, room)["grants"].clone();
    assert_eq!(grants["live"], json!([]), "{}", shown(&list));
    assert_eq!(grants["proposed"][0]["id"], proposal);
    assert_eq!(grants["proposed"][0]["access"], "write");
    assert_eq!(grants["proposed"][0]["service"], "alpha");
    assert_eq!(grants["proposed"][0]["model"], "quick-1");
    assert!(
        grants["proposed"][0]["folder"]
            .as_str()
            .is_some_and(|f| f.to_lowercase().ends_with("\\proj")),
        "{}",
        shown(&grants)
    );

    // FR-18: the owner lowers the level, nobody raises it.
    let raised = s
        .control(
            json!({ "type": "room:grant", "room": room, "proposal": proposal, "access": "full" }),
        )
        .await;
    assert_eq!(raised["error"], "RAISE", "{}", shown(&raised));
    let confirmed = s
        .control(
            json!({ "type": "room:grant", "room": room, "proposal": proposal, "access": "read" }),
        )
        .await;
    assert_eq!(confirmed["ok"], true, "{}", shown(&confirmed));
    assert_eq!(confirmed["worker"], proposal);
    assert_eq!(confirmed["grant"]["access"], "read");
    let again = s
        .control(json!({ "type": "room:grant", "room": room, "proposal": proposal }))
        .await;
    assert_eq!(again["error"], "NOT_FOUND", "{}", shown(&again));

    // The owner gives a grant without a proposal: `full` by default, with commands and steps.
    let issued = s
        .control(
            json!({ "type": "room:grant", "room": room, "service": "alpha", "model": "quick-1",
            "folder": path(&other), "commands": ["cargo test"], "browser": true, "steps": 5 }),
        )
        .await;
    assert_eq!(issued["ok"], true, "{}", shown(&issued));
    let second = issued["worker"].as_u64().expect("a number");
    assert_ne!(second, proposal);
    assert_eq!(issued["grant"]["access"], "full");
    assert_eq!(issued["grant"]["commands"], json!(["cargo test"]));
    assert_eq!(issued["grant"]["browser"], true);
    assert_eq!(issued["grant"]["steps"], 5);
    // The owner too gives only a project folder, and commands only with `full`.
    let owner_denied = s
        .control(
            json!({ "type": "room:grant", "room": room, "service": "alpha", "model": "quick-1",
            "folder": path(&home.join("Desktop")) }),
        )
        .await;
    assert_eq!(
        owner_denied["error"],
        "FOLDER_DENIED",
        "{}",
        shown(&owner_denied)
    );
    let shape = s
        .control(
            json!({ "type": "room:grant", "room": room, "service": "alpha", "model": "quick-1",
            "folder": path(&other), "access": "write", "commands": ["cargo test"] }),
        )
        .await;
    assert_eq!(shape["error"], "INVALID", "{}", shown(&shape));
    let nowhere = s
        .control(
            json!({ "type": "room:grant", "room": room + 50, "service": "alpha", "model": "quick-1",
            "folder": path(&other) }),
        )
        .await;
    assert_eq!(nowhere["error"], "NOT_FOUND", "{}", shown(&nowhere));

    // A proposal the owner declines is gone.
    let declined = s
        .call(&coord, "agent_grant", ask(&proj, "full"))
        .await
        .expect("a second proposal");
    let declined: Value = serde_json::from_str(&declined).expect("JSON");
    let no = s
        .control(
            json!({ "type": "room:grant_decline", "room": room, "proposal": declined["proposal"] }),
        )
        .await;
    assert_eq!(no["ok"], true, "{}", shown(&no));

    // A proposal whose folder is gone when the owner looks at it is not confirmed.
    let gone = profile.root.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let waiting = s
        .call(&coord, "agent_grant", ask(&gone, "read"))
        .await
        .expect("a third proposal");
    let waiting: Value = serde_json::from_str(&waiting).expect("JSON");
    std::fs::remove_dir(&gone).unwrap();
    let stale = s
        .control(json!({ "type": "room:grant", "room": room, "proposal": waiting["proposal"] }))
        .await;
    assert_eq!(stale["error"], "FOLDER_DENIED", "{}", shown(&stale));
    let cleared = s
        .control(
            json!({ "type": "room:grant_decline", "room": room, "proposal": waiting["proposal"] }),
        )
        .await;
    assert_eq!(cleared["ok"], true, "{}", shown(&cleared));

    // FR-17: with the setting Disabled nothing is proposed and nothing is granted.
    let off = s
        .control(json!({ "type": "room:advisor_mode", "mode": "off" }))
        .await;
    assert_eq!(off["ok"], true, "{}", shown(&off));
    let refused = s
        .call(&coord, "agent_grant", ask(&proj, "read"))
        .await
        .expect_err("the setting is Disabled");
    assert!(refused.contains("OFF"), "{refused}");
    let refused = s
        .control(
            json!({ "type": "room:grant", "room": room, "service": "alpha", "model": "quick-1",
            "folder": path(&other) }),
        )
        .await;
    assert_eq!(refused["error"], "OFF", "{}", shown(&refused));
    let on = s
        .control(json!({ "type": "room:advisor_mode", "mode": "allowed" }))
        .await;
    assert_eq!(on["ok"], true, "{}", shown(&on));
    // Kept over a restart.
    s.stop().await;
    let mut s = profile.launch(T0 + 1_000, &settings, false).await;
    let list = s.control(json!({ "type": "room:list" })).await;
    let grants = card(&list, room)["grants"].clone();
    assert_eq!(grants["proposed"], json!([]), "{}", shown(&grants));
    let live = grants["live"].as_array().expect("the grants").clone();
    assert_eq!(live.len(), 2, "{}", shown(&grants));
    assert_eq!(live[0]["id"], proposal);
    assert_eq!(live[0]["access"], "read");
    assert_eq!(live[1]["id"], second);
    assert_eq!(live[1]["commands"], json!(["cargo test"]));

    // Taken back by the owner; gone with the room.
    let revoked = s
        .control(json!({ "type": "room:grant_revoke", "room": room, "worker": proposal }))
        .await;
    assert_eq!(revoked["ok"], true, "{}", shown(&revoked));
    let twice = s
        .control(json!({ "type": "room:grant_revoke", "room": room, "worker": proposal }))
        .await;
    assert_eq!(twice["error"], "NOT_FOUND", "{}", shown(&twice));
    let list = s.control(json!({ "type": "room:list" })).await;
    let live = card(&list, room)["grants"]["live"].clone();
    assert_eq!(live.as_array().map(Vec::len), Some(1), "{}", shown(&live));
    assert_eq!(live[0]["id"], second);
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "{}", shown(&closed));
    let list = s.control(json!({ "type": "room:list" })).await;
    let after = card(&list, room);
    assert!(
        after.is_null() || after["grants"]["live"] == json!([]),
        "no grant outlives its room: {}",
        shown(&after)
    );
    let late = s
        .control(
            json!({ "type": "room:grant", "room": room, "service": "alpha", "model": "quick-1",
            "folder": path(&other) }),
        )
        .await;
    assert_eq!(late["ok"], false, "{}", shown(&late));
    assert_eq!(sim.count(), 0, "a grant asks no provider");
}

/// Off by default: without `SUBAGENTS=on` there is no tool and the owner's command is refused.
#[tokio::test]
async fn without_the_setting_there_is_no_grant() {
    let profile = Profile::new("grant-off");
    let proj = profile.root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("go-coord").await;
    let (room, code_coord, _) = s.open_phrases("Goal", 1).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    let refused = s
        .rpc_raw(
            &coord.secret,
            902,
            "tools/call",
            json!({ "name": "agent_grant", "arguments": { "service": "alpha", "model": "m",
                "folder": proj.to_string_lossy() } }),
        )
        .await;
    assert!(
        refused.contains("\"error\""),
        "the call is refused: {refused}"
    );
    let off = s
        .control(
            json!({ "type": "room:grant", "room": room, "service": "alpha", "model": "m",
            "folder": proj.to_string_lossy() }),
        )
        .await;
    assert_eq!(off["error"], "OFF", "{}", shown(&off));
}
