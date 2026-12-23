//! SPEC-021-rooms-3 FR-8, FR-9 and AC7, AC8: one phrase works in any chat, with no token to make. A chat that
//! connects with the owner key takes a seat with the phrase and is given a personal room number that it passes in
//! every room call; the phrase of the members has no limit unless the owner sets one; a handle is no key.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_phrase`.

mod common;

use common::*;
use serde_json::{Value, json};

const GOAL: &str = "Проверить фразу без токенов goal-77ab";

fn owner(profile: &Profile) -> Agent {
    Agent {
        id: "owner".to_owned(),
        name: "owner key".to_owned(),
        secret: profile.key.clone(),
    }
}

/// The personal room number a join answer hands out: a long number that stands for the seat of that chat. It
/// goes where every room tool wants `room`, so a client that knows no other parameter can pass it.
fn personal_of(text: &str) -> u64 {
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("no card in: {text}"));
    let card: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
    let room = card["room"].as_u64().expect("a room number");
    assert!(
        room >= 1_000_000_000_000,
        "a personal number, not the room: {text}"
    );
    room
}

async fn open(s: &mut Server, extra: Value) -> (u64, String, String, Value) {
    let mut frame = json!({ "type": "room:open", "goal": GOAL, "shared": true, "lang": "ru" });
    for (key, value) in extra.as_object().expect("an object") {
        frame[key] = value.clone();
    }
    let opened = s.control(frame).await;
    assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
    let room = opened["room"].as_u64().expect("room number");
    let coord = opened["code"]
        .as_str()
        .expect("coordinator code")
        .to_owned();
    let code = opened["members"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("no shared code: {}", shown(&opened)))
        .to_owned();
    (room, coord, code, opened)
}

/// AC7 (FR-8): the owner key sits in a room. Every chat that pastes the phrase gets a seat of its own and a
/// `member` handle; with its own handle it sees its seat, with no handle or a made-up one it is turned away,
/// and a chat that lost its context comes back with the handle and the room number.
#[tokio::test]
async fn chats_on_the_owner_key_take_seats_with_one_phrase_and_each_has_its_own_handle() {
    let profile = Profile::new("phrase");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (room, code_coord, code, opened) = open(&mut s, json!({})).await;
    assert!(
        opened["members"]["seats"].is_null(),
        "no limit unless the owner sets one: {}",
        shown(&opened)
    );

    let coordinator = s
        .call(&me, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator phrase works on the owner key");
    let first = s
        .call(&me, "room_join", json!({ "code": code }))
        .await
        .expect("the phrase of the members works on the owner key");
    let second = s
        .call(&me, "room_join", json!({ "code": code }))
        .await
        .expect("a second chat takes a second seat");
    let (pc, p1, p2) = (
        personal_of(&coordinator),
        personal_of(&first),
        personal_of(&second),
    );
    assert!(p1 != p2 && p1 != pc, "every chat has a number of its own");
    assert!(first.contains("Участник 1"), "the first seat: {first}");
    assert!(second.contains("Участник 2"), "the second seat: {second}");
    assert!(
        first.contains(&p1.to_string()),
        "the answer tells the chat which number to pass: {first}"
    );

    let own = s
        .call(&me, "room_board", json!({ "room": p1 }))
        .await
        .expect("a chat sees its own board with its personal number");
    assert!(own.contains(GOAL), "the goal on the board: {own}");
    assert!(
        own.contains(&p1.to_string()) && !own.contains(&format!("\"room\":{room},")),
        "the board speaks of the personal number, not of the room: {own}"
    );
    let bare = s.call(&me, "room_board", json!({ "room": room })).await;
    assert!(
        bare.is_err(),
        "the number of the room itself opens nothing to the owner key: {bare:?}"
    );
    let made_up = s
        .call(&me, "room_board", json!({ "room": 1_000_000_000_001u64 }))
        .await;
    assert!(
        made_up.is_err(),
        "a made-up number opens nothing: {made_up:?}"
    );

    let board = s
        .call(&me, "room_board", json!({ "room": pc }))
        .await
        .expect("the coordinator sees the room");
    assert!(
        board.matches("Участник").count() >= 2,
        "the coordinator sees both members: {board}"
    );

    let back = s
        .call(&me, "room_join", json!({ "room": p2 }))
        .await
        .expect("a chat that lost its context comes back by its personal number");
    assert!(back.contains("Участник 2"), "the same seat: {back}");
    s.stop().await;
}

/// AC8 (FR-9): the phrase of the members has no limit by default, and a limit set by the owner is kept.
#[tokio::test]
async fn the_phrase_of_the_members_has_no_limit_unless_the_owner_sets_one() {
    let profile = Profile::new("phrase-limit");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (_, _, code, _) = open(&mut s, json!({})).await;
    for n in 1..=12 {
        s.call(&me, "room_join", json!({ "code": code }))
            .await
            .unwrap_or_else(|e| panic!("chat {n} takes a seat: {e}"));
    }

    let (_, _, limited, opened) = open(&mut s, json!({ "seats": 2 })).await;
    assert_eq!(opened["members"]["limit"], 2, "{}", shown(&opened));
    for n in 1..=2 {
        s.call(&me, "room_join", json!({ "code": limited }))
            .await
            .unwrap_or_else(|e| panic!("chat {n} of the limited room: {e}"));
    }
    let third = s.call(&me, "room_join", json!({ "code": limited })).await;
    assert!(
        third.is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "the third chat is over the limit"
    );
    s.stop().await;
}

/// AC7 (FR-8): a chat on the owner key hears the tasks of the coordinator. The coordinator hands a task to a role
/// and the member waits with its personal number: it is woken with the task, not turned away.
#[tokio::test]
async fn a_chat_on_the_owner_key_waits_for_its_task_with_its_personal_number() {
    let profile = Profile::new("phrase-wait");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (_, code_coord, code, _) = open(&mut s, json!({})).await;
    let coordinator = s
        .call(&me, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    let member = s
        .call(&me, "room_join", json!({ "code": code }))
        .await
        .expect("a member joins");
    let (pc, pm) = (personal_of(&coordinator), personal_of(&member));

    let given = s
        .call(
            &me,
            "room_assign",
            json!({ "room": pc, "id": 1, "to": "m2", "brief": "say hello brief-31cd" }),
        )
        .await
        .expect("the coordinator hands out a task");
    assert!(given.contains("\"ok\":true"), "{given}");

    let heard = s
        .call(&me, "room_wait", json!({ "room": pm }))
        .await
        .expect("the member waits with its personal number and hears the task");
    assert!(
        heard.contains("brief-31cd"),
        "the task reaches the member: {heard}"
    );
    assert!(
        heard.contains(&pm.to_string()),
        "the answer speaks of the personal number: {heard}"
    );
    s.stop().await;
}

/// FR-10: a code reads like words, `amber-fox-4821`, and a chat may type it in capitals or with spaces around it.
#[tokio::test]
async fn a_code_is_made_of_two_words_and_four_digits() {
    let profile = Profile::new("phrase-readable");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (_, code_coord, code, _) = open(&mut s, json!({})).await;
    for one in [&code_coord, &code] {
        let parts: Vec<&str> = one.split('-').collect();
        assert_eq!(parts.len(), 3, "{one}");
        assert!(
            parts[0].chars().all(|c| c.is_ascii_lowercase()) && parts[0].len() >= 3,
            "{one}"
        );
        assert!(
            parts[1].chars().all(|c| c.is_ascii_lowercase()) && parts[1].len() >= 3,
            "{one}"
        );
        assert!(
            parts[2].len() == 4 && parts[2].chars().all(|c| c.is_ascii_digit()),
            "{one}"
        );
    }
    assert_ne!(code_coord, code);
    let shouted = format!("  {}  ", code_coord.to_uppercase());
    s.call(&me, "room_join", json!({ "code": shouted }))
        .await
        .expect("capitals and spaces around the code do not matter");
    s.stop().await;
}

/// FR-11: a chat names itself after the code, `<code> ClickUp`; the same name twice becomes `ClickUp 2`; with no
/// name it is `Чат`; a name is plain text of 40 signs at most and may carry the model, `ClickUp (Sonnet 5.5)` (rooms-4 FR-13).
#[tokio::test]
async fn a_chat_names_itself_after_the_code() {
    let profile = Profile::new("phrase-names");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (_, code_coord, code, _) = open(&mut s, json!({})).await;
    let coordinator = s
        .call(
            &me,
            "room_join",
            json!({ "code": format!("{code_coord} Claude") }),
        )
        .await
        .expect("the coordinator joins");
    let pc = personal_of(&coordinator);
    for label in [
        "ClickUp",
        "ClickUp",
        "",
        "<b>Cursor</b> with a very long tail that goes on and on",
        "ClickUp (Sonnet 5.5)",
    ] {
        s.call(
            &me,
            "room_join",
            json!({ "code": format!("{code} {label}") }),
        )
        .await
        .expect("a member joins");
    }
    let board = s
        .call(&me, "room_board", json!({ "room": pc }))
        .await
        .expect("the coordinator reads the board");
    let json_part = board.lines().next().expect("a card");
    let card: Value = serde_json::from_str(json_part).expect("json");
    let names: Vec<String> = card["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|m| m["name"].as_str().expect("name").to_owned())
        .collect();
    assert_eq!(names[0], "ClickUp", "{names:?}");
    assert_eq!(names[1], "ClickUp 2", "{names:?}");
    assert_eq!(names[2], "Чат", "{names:?}");
    assert_eq!(
        names[4], "ClickUp (Sonnet 5.5)",
        "the service and the model: {names:?}"
    );
    assert!(
        names[3].chars().count() <= 40 && !names[3].contains('<'),
        "{names:?}"
    );
    assert!(
        names[3].starts_with("bCursorb") || names[3].starts_with("Cursor"),
        "{names:?}"
    );
    s.stop().await;
}

/// SPEC-021-rooms-4 FR-7 (AC6): a chat on the owner key cannot be stopped from writing, so the server tells it which
/// paths the tasks of the others hold. The row of its own task carries `busy`; the brief of the other task never.
#[tokio::test]
async fn a_member_is_told_which_paths_the_others_hold_without_their_briefs() {
    let profile = Profile::new("phrase-busy");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (_, code_coord, code, _) = open(&mut s, json!({})).await;
    let pc = personal_of(
        &s.call(&me, "room_join", json!({ "code": code_coord }))
            .await
            .expect("coordinator"),
    );
    let pa = personal_of(
        &s.call(&me, "room_join", json!({ "code": format!("{code} A") }))
            .await
            .expect("member A"),
    );
    let pb = personal_of(
        &s.call(&me, "room_join", json!({ "code": format!("{code} B") }))
            .await
            .expect("member B"),
    );
    let first = s
        .call(&me, "room_assign", json!({ "room": pc, "id": 1, "to": "A", "brief": "secret-brief-a41", "paths": ["notes/held.txt"] }))
        .await
        .expect("the first task books a path");
    assert!(first.contains("\"ok\":true"), "{first}");
    s.call(
        &me,
        "room_assign",
        json!({ "room": pc, "id": 2, "to": "B", "brief": "plain second" }),
    )
    .await
    .expect("the second task books nothing");
    let heard_b = s
        .call(&me, "room_wait", json!({ "room": pb }))
        .await
        .expect("B hears its task");
    assert!(
        heard_b.contains("\"busy\"") && heard_b.contains("held.txt"),
        "B is told the path is held: {heard_b}"
    );
    assert!(
        !heard_b.contains("secret-brief-a41"),
        "never the brief of the other task: {heard_b}"
    );
    let heard_a = s
        .call(&me, "room_wait", json!({ "room": pa }))
        .await
        .expect("A hears its task");
    assert!(
        !heard_a.contains("\"busy\""),
        "the holder is not told about its own path: {heard_a}"
    );
    s.stop().await;
}

/// SPEC-021-rooms-3 FR-14 (AC13): the rooms need no named tokens. With `ACCESS_TOKENS=off` the server still starts
/// with `SWARM=on`, and chats on the owner key take seats, hear their tasks and answer.
#[tokio::test]
async fn the_rooms_work_with_the_named_tokens_off() {
    let profile = Profile::new("phrase-no-tokens");
    let mut s = profile.launch(T0, &[("ACCESS_TOKENS", "off")], false).await;
    let me = owner(&profile);
    let (_, code_coord, code, _) = open(&mut s, json!({})).await;
    let coordinator = s
        .call(&me, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins without tokens");
    let member = s
        .call(&me, "room_join", json!({ "code": code }))
        .await
        .expect("a member joins without tokens");
    let (pc, pm) = (personal_of(&coordinator), personal_of(&member));
    s.call(
        &me,
        "room_assign",
        json!({ "room": pc, "id": 1, "to": "m2", "brief": "no tokens brief" }),
    )
    .await
    .expect("the coordinator hands out a task");
    let heard = s
        .call(&me, "room_wait", json!({ "room": pm }))
        .await
        .expect("the member hears the task");
    assert!(heard.contains("no tokens brief"), "{heard}");
    s.call(&me, "room_ack", json!({ "room": pm, "id": 1 }))
        .await
        .expect("the member confirms");
    s.stop().await;
}
