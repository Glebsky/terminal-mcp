//! SPEC-021-rooms-4 FR-16..FR-18 and AC14..AC16: the owner reads the feed of a room (what was assigned, confirmed,
//! reported and said) and writes to a member; a member answers the owner with `room_say`. Messages and the feed live
//! in memory only and go to the owner and to the one member they name, never to another member or the coordinator.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_feed`.

mod common;

use common::*;
use serde_json::{Value, json};

const GOAL: &str = "Talk in the feed goal-3a90";

fn owner(profile: &Profile) -> Agent {
    Agent {
        id: "owner".to_owned(),
        name: "owner key".to_owned(),
        secret: profile.key.clone(),
    }
}

fn personal_of(text: &str) -> u64 {
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("no card in: {text}"));
    let card: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
    card["room"].as_u64().expect("a room number")
}

/// A room with a coordinator and one member on the owner key: `(room, coordinator, member)`.
async fn seated(s: &mut Server, me: &Agent) -> (u64, u64, u64) {
    let opened = s
        .control(json!({ "type": "room:open", "goal": GOAL, "shared": true, "lang": "en" }))
        .await;
    assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
    let room = opened["room"].as_u64().expect("room number");
    let coord = opened["code"].as_str().expect("coordinator code");
    let code = opened["members"]["code"].as_str().expect("shared code");
    let c = s
        .call(me, "room_join", json!({ "code": coord }))
        .await
        .expect("the coordinator joins");
    let m = s
        .call(
            me,
            "room_join",
            json!({ "code": format!("{code} ClickUp (Sonnet 5.5)") }),
        )
        .await
        .expect("the member joins");
    (room, personal_of(&c), personal_of(&m))
}

/// AC14 (FR-16): the owner writes to a member; the member hears it in `room_wait` once, with a line that tells it
/// to answer with `room_say`; the other chats of the room hear nothing.
#[tokio::test]
async fn the_owner_writes_to_a_member_and_the_member_wakes_up() {
    let profile = Profile::new("feed-owner-writes");
    let mut s = profile
        .launch(T0, &[("MCP_ROOMS_WAIT_MS", "200")], false)
        .await;
    let me = owner(&profile);
    let (room, pc, pm) = seated(&mut s, &me).await;

    let said = s
        .control(
            json!({ "type": "room:say", "room": room, "to": "m2", "text": "hello-owner-31c9" }),
        )
        .await;
    assert_eq!(said["ok"], true, "{}", shown(&said));

    let heard = s
        .call(&me, "room_wait", json!({ "room": pm }))
        .await
        .expect("the member hears the owner");
    assert!(heard.contains("hello-owner-31c9"), "{heard}");
    assert!(
        heard.contains("room_say"),
        "the line next: names the answer: {heard}"
    );
    let again = s
        .call(&me, "room_wait", json!({ "room": pm }))
        .await
        .expect("the member waits again");
    assert!(!again.contains("hello-owner-31c9"), "heard once: {again}");
    let second = s
        .control(
            json!({ "type": "room:say", "room": room, "to": "m2", "text": "second-line-77ab" }),
        )
        .await;
    assert_eq!(second["ok"], true, "{}", shown(&second));
    let heard_again = s
        .call(&me, "room_wait", json!({ "room": pm }))
        .await
        .expect("the member hears the second line");
    assert!(heard_again.contains("second-line-77ab"), "{heard_again}");
    assert!(
        !heard_again.contains("hello-owner-31c9"),
        "the first line is not told twice: {heard_again}"
    );

    let board = s
        .call(&me, "room_board", json!({ "room": pm }))
        .await
        .expect("board");
    assert!(!board.contains("hello-owner-31c9"), "said once: {board}");
    let other = s
        .call(&me, "room_board", json!({ "room": pc }))
        .await
        .expect("the coordinator board");
    assert!(!other.contains("hello-owner-31c9"), "{other}");
    s.stop().await;
}

/// AC15 (FR-17, FR-18): the feed of the owner holds, in order, the brief, the confirmation, the report, the answer of
/// the member and the line of the owner, each with its author and its time; `after` returns only what is newer.
#[tokio::test]
async fn the_feed_tells_what_was_assigned_reported_and_said() {
    let profile = Profile::new("feed-story");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (room, pc, pm) = seated(&mut s, &me).await;

    s.call(
        &me,
        "room_assign",
        json!({ "room": pc, "id": 1, "to": "m2", "brief": "do the work brief-8e40" }),
    )
    .await
    .expect("assign");
    s.call(&me, "room_wait", json!({ "room": pm }))
        .await
        .expect("the member hears the task");
    s.call(&me, "room_ack", json!({ "room": pm, "id": 1 }))
        .await
        .expect("ack");
    s.call(
        &me,
        "room_report",
        json!({ "room": pm, "id": 1, "body": "all green report-77cd" }),
    )
    .await
    .expect("report");
    s.call(
        &me,
        "room_say",
        json!({ "room": pm, "text": "question-5d0e" }),
    )
    .await
    .expect("the member says");
    let said = s
        .control(json!({ "type": "room:say", "room": room, "to": "m2", "text": "owner-line-9f21" }))
        .await;
    assert_eq!(said["ok"], true, "{}", shown(&said));

    let feed = s
        .control(json!({ "type": "room:feed", "room": room }))
        .await;
    assert_eq!(feed["ok"], true, "{}", shown(&feed));
    let rows = feed["feed"].as_array().expect("feed rows");
    let kinds: Vec<&str> = rows
        .iter()
        .map(|r| r["kind"].as_str().expect("kind"))
        .collect();
    assert_eq!(
        kinds,
        ["assign", "ack", "report", "member", "owner"],
        "{kinds:?}"
    );
    let texts: Vec<&str> = rows
        .iter()
        .map(|r| r["text"].as_str().unwrap_or_default())
        .collect();
    assert!(texts[0].contains("brief-8e40"), "{texts:?}");
    assert!(texts[2].contains("report-77cd"), "{texts:?}");
    assert!(texts[3].contains("question-5d0e"), "{texts:?}");
    assert!(texts[4].contains("owner-line-9f21"), "{texts:?}");
    assert_eq!(rows[0]["to"], "ClickUp (Sonnet 5.5)", "{}", shown(&feed));
    assert_eq!(rows[3]["from"], "ClickUp (Sonnet 5.5)", "{}", shown(&feed));
    assert!(
        rows.iter().all(|r| r["at"].as_u64().is_some()),
        "{}",
        shown(&feed)
    );

    let third = rows[2]["n"].as_u64().expect("n");
    let newer = s
        .control(json!({ "type": "room:feed", "room": room, "after": third }))
        .await;
    let newer_kinds: Vec<&str> = newer["feed"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["kind"].as_str().expect("kind"))
        .collect();
    assert_eq!(newer_kinds, ["member", "owner"], "{}", shown(&newer));

    // the coordinator keeps no reading authority: its board still has no text of the report
    let board = s
        .call(&me, "room_board", json!({ "room": pc }))
        .await
        .expect("board");
    assert!(!board.contains("report-77cd"), "{board}");
    s.stop().await;
}

/// AC16 (FR-16, FR-17): an empty or a too long line, an unknown member and an unknown room are refused, and a seat
/// that was never joined cannot say anything.
#[tokio::test]
async fn bad_lines_and_strangers_are_refused() {
    let profile = Profile::new("feed-refused");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (room, _, pm) = seated(&mut s, &me).await;

    for (frame, want) in [
        (
            json!({ "type": "room:say", "room": room, "to": "m2", "text": "   " }),
            "INVALID",
        ),
        (
            json!({ "type": "room:say", "room": room, "to": "m2", "text": "x".repeat(2049) }),
            "INVALID",
        ),
        (
            json!({ "type": "room:say", "room": room, "to": "m9", "text": "hi" }),
            "DENIED",
        ),
        (
            json!({ "type": "room:say", "room": 999, "to": "m2", "text": "hi" }),
            "NOT_FOUND",
        ),
        (json!({ "type": "room:feed", "room": 999 }), "NOT_FOUND"),
    ] {
        let got = s.control(frame.clone()).await;
        assert_eq!(got["ok"], false, "{frame}: {}", shown(&got));
        assert_eq!(got["error"], want, "{frame}: {}", shown(&got));
    }
    assert!(
        s.call(&me, "room_say", json!({ "room": pm, "text": "  " }))
            .await
            .is_err(),
        "an empty line"
    );
    assert!(
        s.call(&me, "room_say", json!({ "room": 123_456, "text": "hi" }))
            .await
            .is_err(),
        "a seat that was never joined"
    );
    s.stop().await;
}
