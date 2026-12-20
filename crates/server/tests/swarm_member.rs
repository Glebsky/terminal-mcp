//! SPEC-021-rooms-2 task 5, FR-15 and AC15: the coordinator's board lists every member with a stable
//! `member_id`, the name, the role, the state of the seat and the phase of its tasks without any
//! text; `room_assign` takes the id or an unambiguous name; the ids survive a restart; the id of a
//! revoked member is refused.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_member`.

mod common;

use common::*;
use serde_json::{Value, json};

const GOAL: &str = "Проверить обзор участников goal-77c1";
const BRIEF_B: &str = "Собрать данные B brief-4b21";
const BRIEF_C: &str = "Собрать данные C brief-9d07";
const BODY_C: &str = "Отчёт C body-2e58 только для принимающего";

fn board_of(text: &str, label: &str) -> Value {
    parse_room_answer(text, label, &[]).0
}

fn member<'a>(board: &'a Value, name: &str) -> &'a Value {
    board["members"]
        .as_array()
        .unwrap_or_else(|| panic!("the board lists no members: {board}"))
        .iter()
        .find(|m| m["name"] == name)
        .unwrap_or_else(|| panic!("{name} is not on the board: {board}"))
}

fn member_id(board: &Value, name: &str) -> String {
    member(board, name)["member_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{name} has no member_id on the board: {board}"))
        .to_owned()
}

/// AC15 (FR-15): the coordinator's board lists every other member with a stable `member_id`, the
/// name, the role, the state of the seat and the phase of each of its tasks, but no brief or
/// report; a member without the coordinator role sees no list; the ids survive a restart and the
/// tasks can be given by id or by an unambiguous name.
#[tokio::test]
async fn the_board_gives_the_coordinator_stable_member_ids_roles_states_and_phases_but_no_text() {
    let profile = Profile::new("member");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("mb-coord").await;
    let b = s.token("mb-b").await;
    let c = s.token("mb-c").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.call(&b, "room_join", json!({ "code": roles[0] }))
        .await
        .expect("B joins");
    s.call(&c, "room_join", json!({ "code": roles[1] }))
        .await
        .expect("C joins");

    let text = s
        .call(&coord, "room_board", json!({ "room": room }))
        .await
        .expect("the coordinator's board");
    let board = board_of(&text, "first board");
    let listed = board["members"].as_array().expect("members");
    assert_eq!(listed.len(), 2, "the other two members: {board}");
    let id_b = member_id(&board, &b.name);
    let id_c = member_id(&board, &c.name);
    assert_ne!(id_b, id_c, "member ids are unique in a room");
    for who in [&b, &c] {
        let m = member(&board, &who.name);
        assert!(
            m["role"].as_str().is_some_and(|r| !r.is_empty()),
            "{} has no role: {m}",
            who.name
        );
        assert_eq!(m["seat"], "joined", "{}: {m}", who.name);
        assert_eq!(m["tasks"], json!([]), "no tasks yet: {m}");
    }

    // Tasks are given by member id or by an unambiguous name.
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": id_b, "brief": BRIEF_B }),
    )
    .await
    .expect("assign by member_id");
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 2, "to": c.name, "brief": BRIEF_C }),
    )
    .await
    .expect("assign by an unambiguous name");
    s.call(&b, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("B acks");
    s.call(&c, "room_ack", json!({ "room": room, "id": 2 }))
        .await
        .expect("C acks");
    s.call(
        &c,
        "room_report",
        json!({ "room": room, "id": 2, "body": BODY_C }),
    )
    .await
    .expect("C reports");

    let text = s
        .call(&coord, "room_board", json!({ "room": room }))
        .await
        .expect("the board after work");
    let board = board_of(&text, "board after work");
    assert_eq!(
        member(&board, &b.name)["tasks"],
        json!([{ "id": 1, "phase": "received" }]),
        "B holds task 1: {board}"
    );
    assert_eq!(
        member(&board, &c.name)["tasks"],
        json!([{ "id": 2, "phase": "reported" }]),
        "C holds task 2: {board}"
    );
    let listing = board["members"].to_string();
    for mark in ["brief-4b21", "brief-9d07", "body-2e58"] {
        assert!(
            !listing.contains(mark),
            "the member list must not carry texts ({mark}): {listing}"
        );
    }

    // A member who is not the coordinator sees no list of members.
    let own = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("B's own board");
    assert!(
        board_of(&own, "B board").get("members").is_none(),
        "only the coordinator sees the members: {own}"
    );

    // An id nobody holds is refused like an unknown name.
    let refused = s
        .call(
            &coord,
            "room_assign",
            json!({ "room": room, "id": 3, "to": "m999", "brief": BRIEF_B }),
        )
        .await
        .expect_err("an unknown member id");
    assert!(refused.starts_with("DENIED"), "{refused}");

    // The ids are the same after a restart of the server.
    s.stop().await;
    let mut s = profile.launch(T0 + 1_000, &[], false).await;
    let text = s
        .call(&coord, "room_board", json!({ "room": room }))
        .await
        .expect("the board after a restart");
    let board = board_of(&text, "board after restart");
    assert_eq!(member_id(&board, &b.name), id_b, "B keeps its member_id");
    assert_eq!(member_id(&board, &c.name), id_c, "C keeps its member_id");
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 4, "to": id_c, "brief": BRIEF_C }),
    )
    .await
    .expect("assign by member_id after a restart");
    s.stop().await;
}

/// AC15 (FR-15): a name means the live member; the id of a revoked member is refused.
#[tokio::test]
async fn a_name_means_the_live_member_and_the_id_of_a_revoked_member_is_refused() {
    let profile = Profile::new("twin");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("tw-coord").await;
    let old = s.token("tw-twin").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.call(&old, "room_join", json!({ "code": roles[0] }))
        .await
        .expect("the first twin joins");
    let text = s
        .call(&coord, "room_board", json!({ "room": room }))
        .await
        .expect("the board");
    let id_old = member_id(&board_of(&text, "board"), &old.name);

    let revoked = s
        .control(json!({ "type": "token:revoke", "id": old.id }))
        .await;
    assert_eq!(revoked["ok"], true, "token:revoke: {}", shown(&revoked));
    let new = s.token("tw-twin").await;
    s.call(&new, "room_join", json!({ "code": roles[1] }))
        .await
        .expect("the second twin joins");

    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": "tw-twin", "brief": BRIEF_B }),
    )
    .await
    .expect("the name reaches the live twin");
    let refused = s
        .call(
            &coord,
            "room_assign",
            json!({ "room": room, "id": 2, "to": id_old, "brief": BRIEF_C }),
        )
        .await
        .expect_err("the id of a revoked member");
    assert!(refused.starts_with("DENIED"), "{refused}");
    let text = s
        .call(&new, "room_board", json!({ "room": room }))
        .await
        .expect("the live twin's board");
    let own = board_of(&text, "twin board");
    assert_eq!(
        own["tasks"].as_array().map(Vec::len),
        Some(1),
        "the task went to the live twin: {own}"
    );
    s.stop().await;
}
