//! SPEC-021-rooms-2 task 8, FR-18 and AC14: a task with `after` waits until the tasks before it are
//! accepted, does not give its text to the holder meanwhile, becomes `assigned` by itself after the
//! last acceptance, is refused as `CYCLE` when tasks wait for each other, and is `blocked` when a
//! task it waits for is lost with its holder.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_deps`.

mod common;

use common::*;
use serde_json::{Value, json};

const GOAL: &str = "Зависимые задания goal-8d13";
const FIRST: &str = "Первое задание brief-first-71aa";
const SECOND: &str = "Второе задание brief-second-w8e2";

async fn join_all(s: &mut Server, coord_code: String, coord: &Agent, others: &[(&Agent, &String)]) {
    s.call(coord, "room_join", json!({ "code": coord_code }))
        .await
        .expect("the coordinator joins");
    for (agent, code) in others {
        s.call(agent, "room_join", json!({ "code": code }))
            .await
            .unwrap_or_else(|e| panic!("{} joins: {e}", agent.name));
    }
}

async fn assign(
    s: &mut Server,
    coord: &Agent,
    room: u64,
    id: u64,
    to: &Agent,
    brief: &str,
    after: Value,
) -> Result<String, String> {
    s.call(
        coord,
        "room_assign",
        json!({ "room": room, "id": id, "to": to.name, "brief": brief, "after": after }),
    )
    .await
}

/// The phase the coordinator sees for task `id`.
async fn phase(s: &mut Server, coord: &Agent, room: u64, id: u64) -> String {
    let board = s
        .call(coord, "room_board", json!({ "room": room }))
        .await
        .expect("the board");
    let (board, _) = parse_room_answer(&board, "board", &[]);
    for member in board["members"].as_array().cloned().unwrap_or_default() {
        for task in member["tasks"].as_array().cloned().unwrap_or_default() {
            if task["id"] == id {
                return task["phase"].as_str().unwrap_or_default().to_owned();
            }
        }
    }
    "none".to_owned()
}

/// AC14 (FR-18): the text is not given while the task waits, the task is `assigned` by itself after
/// the acceptance of the task it waits for.
#[tokio::test]
async fn a_task_waits_for_the_tasks_before_it_and_starts_by_itself() {
    let profile = Profile::new("deps-wait");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("dw-coord").await;
    let a = s.token("dw-a").await;
    let b = s.token("dw-b").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    join_all(
        &mut s,
        code_coord,
        &coord,
        &[(&a, &roles[0]), (&b, &roles[1])],
    )
    .await;
    assign(&mut s, &coord, room, 1, &a, FIRST, json!([]))
        .await
        .expect("the first task");
    assign(&mut s, &coord, room, 2, &b, SECOND, json!([1]))
        .await
        .expect("the waiting task");
    assert_eq!(phase(&mut s, &coord, room, 2).await, "waiting");

    // The holder sees nothing of it, and cannot take it.
    let own = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("B's board");
    assert!(
        !own.contains("brief-second-w8e2"),
        "the text of a waiting task leaked: {own}"
    );
    assert!(
        s.call(&b, "room_ack", json!({ "room": room, "id": 2 }))
            .await
            .is_err()
    );

    // Reported is not accepted: the task still waits.
    s.call(&a, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("A acks");
    s.call(
        &a,
        "room_report",
        json!({ "room": room, "id": 1, "body": "done" }),
    )
    .await
    .expect("A reports");
    assert_eq!(phase(&mut s, &coord, room, 2).await, "waiting");

    let accepted = s
        .control(json!({ "type": "room:accept", "room": room, "id": 1 }))
        .await;
    assert_eq!(accepted["ok"], true, "room:accept: {}", shown(&accepted));
    assert_eq!(phase(&mut s, &coord, room, 2).await, "assigned");
    let own = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("B's board");
    assert!(
        own.contains("brief-second-w8e2"),
        "the text must be given now: {own}"
    );
    s.call(&b, "room_ack", json!({ "room": room, "id": 2 }))
        .await
        .expect("B takes it");

    // The waiting state is kept across a restart.
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 3, "to": a.name, "brief": FIRST, "after": [2] }),
    )
    .await
    .expect("a task after the second");
    s.stop().await;
    let mut s = profile.launch(T0 + 1_000, &[], false).await;
    assert_eq!(phase(&mut s, &coord, room, 3).await, "waiting");
    s.stop().await;
}

/// AC14: tasks that wait for each other are `CYCLE`, a task after itself too; more than 8 are
/// `INVALID`.
#[tokio::test]
async fn tasks_that_wait_for_each_other_are_a_cycle() {
    let profile = Profile::new("deps-cycle");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("dc-coord").await;
    let a = s.token("dc-a").await;
    let b = s.token("dc-b").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    join_all(
        &mut s,
        code_coord,
        &coord,
        &[(&a, &roles[0]), (&b, &roles[1])],
    )
    .await;
    assign(&mut s, &coord, room, 3, &a, FIRST, json!([4]))
        .await
        .expect("3 after 4");
    let cycle = assign(&mut s, &coord, room, 4, &b, SECOND, json!([3])).await;
    assert!(
        cycle.as_ref().is_err_and(|e| e.starts_with("CYCLE")),
        "{cycle:?}"
    );
    let itself = assign(&mut s, &coord, room, 5, &b, SECOND, json!([5])).await;
    assert!(
        itself.as_ref().is_err_and(|e| e.starts_with("CYCLE")),
        "{itself:?}"
    );
    let many: Vec<u64> = (10..19).collect();
    let too_many = assign(&mut s, &coord, room, 6, &b, SECOND, json!(many)).await;
    assert!(
        too_many.as_ref().is_err_and(|e| e.starts_with("INVALID")),
        "{too_many:?}"
    );
    // The refused tasks were not given.
    assert_eq!(phase(&mut s, &coord, room, 4).await, "none");
    assert_eq!(phase(&mut s, &coord, room, 5).await, "none");
    s.stop().await;
}

/// AC14: a task whose predecessor is lost with its holder is `blocked`, and the coordinator sees it.
#[tokio::test]
async fn a_lost_predecessor_blocks_the_tasks_after_it() {
    let profile = Profile::new("deps-blocked");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("db-coord").await;
    let a = s.token("db-a").await;
    let b = s.token("db-b").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    join_all(
        &mut s,
        code_coord,
        &coord,
        &[(&a, &roles[0]), (&b, &roles[1])],
    )
    .await;
    assign(&mut s, &coord, room, 1, &a, FIRST, json!([]))
        .await
        .expect("the first task");
    assign(&mut s, &coord, room, 2, &b, SECOND, json!([1]))
        .await
        .expect("the waiting task");
    let taken = s
        .control(json!({ "type": "room:revoke", "room": room, "token": a.id }))
        .await;
    assert_eq!(taken["ok"], true, "room:revoke: {}", shown(&taken));
    assert_eq!(phase(&mut s, &coord, room, 2).await, "blocked");
    let own = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("B's board");
    assert!(
        !own.contains("brief-second-w8e2"),
        "a blocked task gives no text: {own}"
    );
    s.stop().await;
}

/// SPEC-021-rooms-4 FR-8 (AC7): a task with `after` may book paths. It does not clash with the task it
/// waits for, a stranger still does, and the path is booked for its holder when it starts.
#[tokio::test]
async fn a_task_after_another_books_its_paths_when_it_starts() {
    let profile = Profile::new("deps-paths");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("dp-coord").await;
    let a = s.token("dp-a").await;
    let b = s.token("dp-b").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    join_all(
        &mut s,
        code_coord,
        &coord,
        &[(&a, &roles[0]), (&b, &roles[1])],
    )
    .await;
    let path = json!(["deps-seq/shared.txt"]);
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": a.name, "brief": FIRST, "paths": path }),
    )
    .await
    .expect("task 1 books the path");
    let waits = s
        .call(
            &coord,
            "room_assign",
            json!({ "room": room, "id": 2, "to": b.name, "brief": SECOND, "after": [1], "paths": path }),
        )
        .await
        .expect("a task after another may want the same path");
    assert!(waits.contains("waiting"), "{waits}");
    let stranger = s
        .call(
            &coord,
            "room_assign",
            json!({ "room": room, "id": 3, "to": b.name, "brief": SECOND, "paths": path }),
        )
        .await;
    assert!(
        stranger.as_ref().is_err_and(|e| e.starts_with("CONFLICT")),
        "{stranger:?}"
    );

    s.call(&a, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("A acks");
    s.call(
        &a,
        "room_report",
        json!({ "room": room, "id": 1, "body": "done" }),
    )
    .await
    .expect("A reports");
    let accepted = s
        .control(json!({ "type": "room:accept", "room": room, "id": 1 }))
        .await;
    assert_eq!(accepted["ok"], true, "room:accept: {}", shown(&accepted));
    assert_eq!(phase(&mut s, &coord, room, 2).await, "assigned");
    let again = s
        .call(
            &coord,
            "room_assign",
            json!({ "room": room, "id": 4, "to": a.name, "brief": FIRST, "paths": path }),
        )
        .await;
    assert!(
        again.as_ref().is_err_and(|e| e.starts_with("CONFLICT")),
        "booked for B now: {again:?}"
    );
    s.stop().await;
}
