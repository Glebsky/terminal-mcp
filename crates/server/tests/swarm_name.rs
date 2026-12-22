//! SPEC-021-rooms-4 FR-9 and FR-10, AC8 and AC9: the goal of a room is only its name (it may be left empty), and
//! the task is written by the owner in the chat of the coordinator, who is told so on joining.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_name`.

mod common;

use common::*;
use serde_json::{Value, json};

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

fn next_line(text: &str) -> String {
    text.lines()
        .find(|line| line.starts_with("next:"))
        .unwrap_or_else(|| panic!("no next: line in: {text}"))
        .to_owned()
}

/// AC8 (FR-9): a room opened with no goal, or with blanks only, gets the name "Room N" in the language of the
/// owner; a short name is kept as it is.
#[tokio::test]
async fn a_room_without_a_goal_is_named_by_its_number() {
    let profile = Profile::new("name-default");
    let mut s = profile.launch(T0, &[], false).await;

    let empty = s
        .control(json!({ "type": "room:open", "goal": "", "shared": true, "lang": "en" }))
        .await;
    assert_eq!(
        empty["ok"],
        true,
        "an empty goal is allowed: {}",
        shown(&empty)
    );
    let blank = s
        .control(json!({ "type": "room:open", "goal": "   ", "shared": true, "lang": "ru" }))
        .await;
    assert_eq!(blank["ok"], true, "blanks are allowed: {}", shown(&blank));
    let named = s
        .control(json!({ "type": "room:open", "goal": "Release 7", "shared": true, "lang": "en" }))
        .await;
    assert_eq!(named["ok"], true, "{}", shown(&named));

    let list = s.control(json!({ "type": "room:list" })).await;
    let goals: Vec<String> = list["rooms"]
        .as_array()
        .expect("rooms")
        .iter()
        .map(|r| r["goal"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert!(goals.contains(&"Room 1".to_owned()), "{goals:?}");
    assert!(goals.contains(&"Комната 2".to_owned()), "{goals:?}");
    assert!(goals.contains(&"Release 7".to_owned()), "{goals:?}");
}

/// AC9 (FR-10): the coordinator who has no task yet is told to say that it waits for the task of the human and
/// to end its turn instead of sitting in `room_wait`; once it has handed out a task it waits for events.
#[tokio::test]
async fn the_coordinator_is_told_to_wait_for_the_task_of_the_human() {
    let profile = Profile::new("name-coordinator");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);

    let opened = s
        .control(json!({ "type": "room:open", "goal": "", "shared": true, "lang": "en" }))
        .await;
    assert_eq!(opened["ok"], true, "{}", shown(&opened));
    let coord = opened["code"].as_str().expect("coordinator code");
    let code = opened["members"]["code"].as_str().expect("shared code");

    let joined = s
        .call(&me, "room_join", json!({ "code": coord }))
        .await
        .expect("the coordinator joins");
    let pc = personal_of(&joined);
    let first = next_line(&joined);
    assert!(first.contains("ждёшь его задачу"), "{first}");
    assert!(first.contains("room_assign"), "{first}");

    let member = s
        .call(&me, "room_join", json!({ "code": code }))
        .await
        .expect("the member joins");
    let pm = personal_of(&member);
    assert!(
        !next_line(&member).contains("ждёшь его задачу"),
        "the member is not told to wait for the human: {member}"
    );

    s.call(
        &me,
        "room_assign",
        json!({ "room": pc, "id": 1, "to": "m2", "brief": "do the work brief-4c10" }),
    )
    .await
    .expect("assign");
    let board = s
        .call(&me, "room_board", json!({ "room": pc }))
        .await
        .expect("board");
    let after = next_line(&board);
    assert!(!after.contains("ждёшь его задачу"), "{after}");
    assert!(after.contains("room_wait"), "{after}");
    let _ = pm;
}
