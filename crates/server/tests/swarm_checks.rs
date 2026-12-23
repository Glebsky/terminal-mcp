//! SPEC-021-rooms-4 FR-1..FR-6 and AC1..AC6: the server checks the result of a member with the commands of the
//! owner, and the coordinator and the member see only the state of the check, never the text of a report or the
//! output of a command.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_checks`.

mod common;

use common::*;
use serde_json::{Value, json};
use std::time::Duration;

const GOAL: &str = "Check the results goal-5d21";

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

/// A room with a coordinator and one member on the owner key; `checks` are the commands of the owner.
async fn seated(s: &mut Server, me: &Agent, extra: Value) -> (u64, u64, u64) {
    let mut frame = json!({ "type": "room:open", "goal": GOAL, "shared": true, "lang": "en" });
    for (key, value) in extra.as_object().expect("an object") {
        frame[key] = value.clone();
    }
    let opened = s.control(frame).await;
    assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
    let room = opened["room"].as_u64().expect("room number");
    let coord = opened["code"].as_str().expect("coordinator code");
    let code = opened["members"]["code"].as_str().expect("shared code");
    let c = s
        .call(me, "room_join", json!({ "code": coord }))
        .await
        .expect("the coordinator joins");
    let m = s
        .call(me, "room_join", json!({ "code": code }))
        .await
        .expect("the member joins");
    (room, personal_of(&c), personal_of(&m))
}

/// The coordinator hands task 1 to the member, who waits, confirms and hands in `body`.
async fn finished(s: &mut Server, me: &Agent, pc: u64, pm: u64, body: &str) {
    s.call(
        me,
        "room_assign",
        json!({ "room": pc, "id": 1, "to": "m2", "brief": "do the work brief-8e40" }),
    )
    .await
    .expect("assign");
    s.call(me, "room_wait", json!({ "room": pm }))
        .await
        .expect("the member hears the task");
    s.call(me, "room_ack", json!({ "room": pm, "id": 1 }))
        .await
        .expect("ack");
    s.call(
        me,
        "room_report",
        json!({ "room": pm, "id": 1, "body": body }),
    )
    .await
    .expect("report");
}

/// The board of the coordinator once task 1 shows `check` with the state `want`.
async fn board_with(s: &mut Server, me: &Agent, pc: u64, want: &str) -> String {
    let mut last = String::new();
    for _ in 0..240 {
        let board = s
            .call(me, "room_board", json!({ "room": pc }))
            .await
            .expect("board");
        if board.contains(&format!("\"check\":\"{want}\"")) {
            return board;
        }
        last = board;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("assertion failed: the check never became {want} in 60 s, the last board: {last}");
}

/// AC1, AC2 (FR-1, FR-2, FR-3): a command that fails gives `failed` and one that passes gives `passed`; the
/// member that wrote "all green" is not believed, and the text of the report is nowhere on the board.
#[tokio::test]
async fn the_server_checks_the_result_and_shows_only_the_state() {
    let profile = Profile::new("checks-state");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);

    let (_, pc, pm) = seated(&mut s, &me, json!({ "checks": ["exit 1"] })).await;
    finished(&mut s, &me, pc, pm, "all green, 24 of 24 tests report-31ab").await;
    let board = board_with(&mut s, &me, pc, "failed").await;
    assert!(
        !board.contains("report-31ab"),
        "no text of the report: {board}"
    );
    let own = s
        .call(&me, "room_board", json!({ "room": pm }))
        .await
        .expect("the board of the member");
    assert!(
        own.contains("\"check\":\"failed\""),
        "the member sees it too: {own}"
    );

    let (_, pc, pm) = seated(&mut s, &me, json!({ "checks": ["exit 0", "exit 0"] })).await;
    finished(&mut s, &me, pc, pm, "done").await;
    board_with(&mut s, &me, pc, "passed").await;
    s.stop().await;
}

/// AC3 (FR-4): without commands a task has no `check` at all; with a command it is `running` until the command
/// ends, and the output of the command is nowhere.
#[tokio::test]
async fn no_commands_no_check_and_the_output_is_never_shown() {
    let profile = Profile::new("checks-none");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);

    let (_, pc, pm) = seated(&mut s, &me, json!({})).await;
    finished(&mut s, &me, pc, pm, "done").await;
    let board = s
        .call(&me, "room_board", json!({ "room": pc }))
        .await
        .expect("board");
    assert!(
        !board.contains("\"check\""),
        "no commands, no check: {board}"
    );

    let (_, pc, pm) = seated(
        &mut s,
        &me,
        json!({ "checks": ["Write-Output out-marker-3c1d; exit 1"] }),
    )
    .await;
    finished(&mut s, &me, pc, pm, "done").await;
    let board = board_with(&mut s, &me, pc, "failed").await;
    let woken = s
        .call(&me, "room_wait", json!({ "room": pc }))
        .await
        .expect("the coordinator is woken by the result of the check");
    for text in [&board, &woken] {
        assert!(!text.contains("out-marker-3c1d"), "no output: {text}");
    }
    s.stop().await;
}

/// AC4 (FR-1): the commands are the owner's and limited: up to 5, up to 512 characters each, no empty ones.
#[tokio::test]
async fn the_commands_of_the_owner_are_limited() {
    let profile = Profile::new("checks-limits");
    let mut s = profile.launch(T0, &[], false).await;
    let long = "x".repeat(513);
    for bad in [
        json!(["a", "b", "c", "d", "e", "f"]),
        json!([long]),
        json!([""]),
        json!("cargo test"),
        json!([1]),
    ] {
        let opened = s
            .control(json!({ "type": "room:open", "goal": GOAL, "shared": true, "checks": bad }))
            .await;
        assert_eq!(opened["ok"], false, "{}", shown(&opened));
        assert_eq!(opened["error"], "INVALID", "{}", shown(&opened));
    }
    let five = s
        .control(json!({
            "type": "room:open", "goal": GOAL, "shared": true,
            "checks": ["a", "b", "c", "d", "e"],
        }))
        .await;
    assert_eq!(five["ok"], true, "{}", shown(&five));
    s.stop().await;
}

/// AC5 (FR-5): a check that did not end when the server stopped is `not_run` after the restart, never
/// `passed`.
#[tokio::test]
async fn a_check_cut_short_by_a_restart_is_not_run() {
    let profile = Profile::new("checks-restart");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (_, pc, pm) = seated(&mut s, &me, json!({ "checks": ["Start-Sleep 60"] })).await;
    finished(&mut s, &me, pc, pm, "done").await;
    board_with(&mut s, &me, pc, "running").await;
    s.stop().await;

    let mut s = profile.launch(T0, &[], false).await;
    board_with(&mut s, &me, pc, "not_run").await;
    s.stop().await;
}

/// AC10 (FR-11): the list of rooms gives the owner the state of the check of each task, and never the text of a
/// report.
#[tokio::test]
async fn the_owner_sees_the_state_of_the_check_in_the_list_of_rooms() {
    let profile = Profile::new("checks-owner-list");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);

    let (room, pc, pm) = seated(&mut s, &me, json!({ "checks": ["exit 1"] })).await;
    finished(&mut s, &me, pc, pm, "all green report-77cd").await;
    board_with(&mut s, &me, pc, "failed").await;
    let list = s.control(json!({ "type": "room:list" })).await;
    let rooms = list["rooms"].as_array().expect("rooms");
    let row = rooms
        .iter()
        .find(|r| r["room"].as_u64() == Some(room))
        .expect("the room is listed");
    assert_eq!(row["tasks"][0]["check"], "failed", "{list}");
    assert!(
        !list.to_string().contains("report-77cd"),
        "no text of the report: {list}"
    );
    s.stop().await;
}

/// AC18 (FR-19): with `auto_accept` a task whose check passed is accepted by the server; a failed one is not.
#[tokio::test]
async fn a_passed_check_accepts_the_task_when_the_owner_asked_for_it() {
    let profile = Profile::new("checks-auto-accept");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);

    let (room, pc, pm) = seated(
        &mut s,
        &me,
        json!({ "checks": ["exit 0"], "auto_accept": true }),
    )
    .await;
    finished(&mut s, &me, pc, pm, "all green report-aa01").await;
    board_with(&mut s, &me, pc, "passed").await;
    let list = s.control(json!({ "type": "room:list" })).await;
    let row = list["rooms"]
        .as_array()
        .expect("rooms")
        .iter()
        .find(|r| r["room"].as_u64() == Some(room))
        .expect("the room is listed");
    assert_eq!(row["tasks"][0]["phase"], "accepted", "{list}");
    s.stop().await;
}

/// AC19 (FR-20): the member hands task 1 in with `status`; returns the row of the task in the list of rooms.
async fn handed_in_with(name: &str, status: Option<&str>) -> Value {
    let profile = Profile::new(name);
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (room, pc, pm) = seated(&mut s, &me, json!({})).await;
    s.call(
        &me,
        "room_assign",
        json!({ "room": pc, "id": 1, "to": "m2", "brief": "do the work brief-8e40" }),
    )
    .await
    .expect("assign");
    s.call(&me, "room_wait", json!({ "room": pm }))
        .await
        .expect("hears");
    s.call(&me, "room_ack", json!({ "room": pm, "id": 1 }))
        .await
        .expect("ack");
    let mut args = json!({ "room": pm, "id": 1, "body": "report-body-2a9f" });
    if let Some(status) = status {
        args["status"] = json!(status);
        if status == "failed" {
            args["reason"] = json!("reason-5c7e");
        }
    }
    s.call(&me, "room_report", args).await.expect("report");
    let list = s.control(json!({ "type": "room:list" })).await;
    s.stop().await;
    let rooms = list["rooms"].as_array().expect("rooms").clone();
    rooms
        .iter()
        .find(|r| r["room"].as_u64() == Some(room))
        .expect("the room is listed")["tasks"][0]
        .clone()
}

#[tokio::test]
async fn a_report_marked_done_is_accepted_by_the_server() {
    let task = handed_in_with("rs-done", Some("done")).await;
    assert_eq!(task["phase"], "accepted", "{task}");
    assert_eq!(task["result"], "done", "{task}");
}

#[tokio::test]
async fn a_report_marked_failed_stays_red_and_is_not_accepted() {
    let task = handed_in_with("rs-failed", Some("failed")).await;
    assert_eq!(task["phase"], "reported", "{task}");
    assert_eq!(task["result"], "failed", "{task}");
    assert_eq!(task["reason"], "reason-5c7e", "{task}");
}

#[tokio::test]
async fn a_report_without_a_known_status_waits_for_the_owner() {
    for status in [None, Some("maybe")] {
        let task = handed_in_with(&format!("rs-{}", status.unwrap_or("none")), status).await;
        assert_eq!(task["phase"], "reported", "{status:?}: {task}");
        assert!(task["result"].is_null(), "{status:?}: {task}");
    }
}

/// AC23 (FR-26): the coordinator sees `result` and `reason` of a failed task on its board, never the report text,
/// and `next:` names the failed task.
#[tokio::test]
async fn the_coordinator_board_tells_why_a_task_failed() {
    let profile = Profile::new("rs-why");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (_, pc, pm) = seated(&mut s, &me, json!({})).await;
    s.call(
        &me,
        "room_assign",
        json!({ "room": pc, "id": 1, "to": "m2", "brief": "do the work brief-8e40" }),
    )
    .await
    .expect("assign");
    s.call(&me, "room_wait", json!({ "room": pm }))
        .await
        .expect("hears");
    s.call(&me, "room_ack", json!({ "room": pm, "id": 1 }))
        .await
        .expect("ack");
    s.call(
        &me,
        "room_report",
        json!({ "room": pm, "id": 1, "body": "report-body-2a9f", "status": "failed", "reason": "reason-5c7e" }),
    )
    .await
    .expect("report");
    let board = s
        .call(&me, "room_board", json!({ "room": pc }))
        .await
        .expect("board");
    assert!(
        board.contains("reason-5c7e"),
        "the reason is on the board: {board}"
    );
    assert!(board.contains("\"result\":\"failed\""), "{board}");
    assert!(
        !board.contains("report-body-2a9f"),
        "the report text stays closed: {board}"
    );
    assert!(board.contains("next: задание 1 не выполнено"), "{board}");
    s.call(
        &me,
        "room_assign",
        json!({ "room": pc, "id": 2, "to": "m2", "brief": "the same, fixed" }),
    )
    .await
    .expect("assign again");
    let board = s
        .call(&me, "room_board", json!({ "room": pc }))
        .await
        .expect("board");
    s.stop().await;
    assert!(
        !board.contains("next: задание 1 не выполнено"),
        "a task given again is not named again: {board}"
    );
}

/// AC20 (FR-21): a chat without a named token is never refused a file because a task booked it.
#[tokio::test]
async fn a_chat_without_a_token_writes_a_booked_file() {
    let profile = Profile::new("lease-owner-key");
    let mut s = profile.launch(T0, &[], false).await;
    let me = owner(&profile);
    let (_room, pc, _pm) = seated(&mut s, &me, json!({})).await;
    s.call(
        &me,
        "room_assign",
        json!({ "room": pc, "id": 1, "to": "m2", "brief": "book a file", "paths": ["lease-probe.txt"] }),
    )
    .await
    .expect("assign with a booking");
    let wrote = s
        .call(
            &me,
            "file_write",
            json!({ "path": "lease-probe.txt", "data": "x" }),
        )
        .await;
    if let Err(e) = &wrote {
        assert!(!e.contains("FILE_LEASED"), "not refused by a booking: {e}");
    }
    s.stop().await;
}
