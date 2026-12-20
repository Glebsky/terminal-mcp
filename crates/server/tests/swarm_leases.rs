//! SPEC-021-rooms-2 task 6, FR-8, FR-9 and AC6: a path booked for a member in `room_assign` is
//! refused to every other token before any change, with a neutral text; the booking ends when the
//! report is handed in, when the token is revoked, when the room is closed, and after five minutes
//! without a call of the holder, which also marks the task `stalled`.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_leases`.

mod common;

use common::*;
use serde_json::{Value, json};

const GOAL: &str = "Р—Р°Р±СЂРѕРЅРёСЂРѕРІР°С‚СЊ С„Р°Р№Р»С‹ goal-5a90";
const BRIEF: &str = "Р—Р°РґР°РЅРёРµ РґР»СЏ РёСЃРїРѕР»РЅРёС‚РµР»СЏ brief-31de";
const V2: &[(&str, &str)] = &[("TOOLS_V2", "on")];

fn write_file(profile: &Profile, path: &str, text: &str) {
    let full = profile.root.join(path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("a folder for the test file");
    }
    std::fs::write(full, text).expect("a test file");
}

fn read_file(profile: &Profile, path: &str) -> Option<String> {
    std::fs::read_to_string(profile.root.join(path)).ok()
}

async fn put(s: &mut Server, who: &Agent, path: &str) -> Result<String, String> {
    s.call(
        who,
        "file_write",
        json!({ "path": path, "data": "changed" }),
    )
    .await
}

/// The refusal is the same for every booked path and says nothing of the room, who holds it or why.
fn assert_leased(answer: Result<String, String>, what: &str, secrets: &[&str]) {
    let text = answer.expect_err(&format!("{what} must be refused"));
    assert!(text.contains("FILE_LEASED"), "{what}: {text}");
    let lower = text.to_lowercase();
    assert!(
        !lower.contains("room"),
        "{what}: the text names a room: {text}"
    );
    for secret in secrets {
        assert!(
            !text.contains(secret),
            "{what}: the text leaks {secret}: {text}"
        );
    }
}

async fn join_all(
    s: &mut Server,
    room: u64,
    coord_code: String,
    coord: &Agent,
    others: &[(&Agent, &String)],
) {
    s.call(coord, "room_join", json!({ "code": coord_code }))
        .await
        .expect("the coordinator joins");
    for (agent, code) in others {
        s.call(agent, "room_join", json!({ "code": code }))
            .await
            .unwrap_or_else(|e| panic!("{} joins room {room}: {e}", agent.name));
    }
}

/// AC6 (FR-8): every other token is refused before any change, by every writing tool, for a booked
/// file and for a booked folder; reading, the holder and free paths are not touched.
#[tokio::test]
async fn a_booked_path_is_refused_to_every_other_writer_before_any_change() {
    let profile = Profile::new("lease");
    write_file(&profile, "solo.txt", "original");
    write_file(&profile, "work-b/a.txt", "original");
    write_file(&profile, "free0.txt", "free");
    write_file(&profile, "deep/inner.txt", "original");
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("ls-coord").await;
    let b = s.token("ls-b").await;
    let c = s.token("ls-c").await;
    let d = s.token("ls-d").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 1).await;
    join_all(&mut s, room, code_coord, &coord, &[(&b, &roles[0])]).await;
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": b.name, "brief": BRIEF, "paths": ["work-b", "solo.txt", "deep/inner.txt"] }),
    )
    .await
    .expect("assign with paths");
    let marks = [
        b.name.as_str(),
        coord.name.as_str(),
        "brief-31de",
        "goal-5a90",
    ];

    assert_leased(
        put(&mut s, &c, "solo.txt").await,
        "file_write of a booked file",
        &marks,
    );
    assert_leased(
        put(&mut s, &c, "work-b/new.txt").await,
        "file_write inside a booked folder",
        &marks,
    );
    assert_leased(
        put(&mut s, &d, "solo.txt").await,
        "file_write of a token outside the room",
        &marks,
    );
    assert_leased(
        put(&mut s, &coord, "solo.txt").await,
        "file_write of the coordinator",
        &marks,
    );
    assert_leased(
        s.call(
            &c,
            "file_replace",
            json!({ "path": "work-b/a.txt", "target": "original", "replacement": "x" }),
        )
        .await,
        "file_replace",
        &marks,
    );
    assert_leased(
        s.call(&c, "file_delete", json!({ "path": "work-b/a.txt" }))
            .await,
        "file_delete of a booked file",
        &marks,
    );
    assert_leased(
        s.call(
            &c,
            "file_delete",
            json!({ "path": "work-b", "recursive": true }),
        )
        .await,
        "file_delete of the booked folder itself",
        &marks,
    );
    assert_leased(
        s.call(&c, "file_mkdir", json!({ "path": "work-b/sub" }))
            .await,
        "file_mkdir inside a booked folder",
        &marks,
    );
    assert_leased(
        s.call(
            &c,
            "file_move",
            json!({ "source": "work-b/a.txt", "destination": "away.txt" }),
        )
        .await,
        "file_move away from a booked folder",
        &marks,
    );
    assert_leased(
        s.call(
            &c,
            "file_move",
            json!({ "source": "free0.txt", "destination": "work-b/z.txt" }),
        )
        .await,
        "file_move into a booked folder",
        &marks,
    );
    assert_leased(
        s.call(
            &c,
            "file_copy",
            json!({ "source": "free0.txt", "destination": "work-b/c.txt" }),
        )
        .await,
        "file_copy into a booked folder",
        &marks,
    );

    // A folder around a booked file is booked as far as it goes: it cannot be deleted or moved.
    assert_leased(
        s.call(
            &c,
            "file_delete",
            json!({ "path": "deep", "recursive": true }),
        )
        .await,
        "file_delete of a folder around a booked file",
        &marks,
    );
    assert_leased(
        s.call(
            &c,
            "file_move",
            json!({ "source": "deep", "destination": "deep-away" }),
        )
        .await,
        "file_move of a folder around a booked file",
        &marks,
    );
    assert_eq!(
        read_file(&profile, "deep/inner.txt").as_deref(),
        Some("original")
    );

    // Nothing changed.    assert_eq!(read_file(&profile, "solo.txt").as_deref(), Some("original"));
    assert_eq!(
        read_file(&profile, "work-b/a.txt").as_deref(),
        Some("original")
    );
    for gone in ["work-b/new.txt", "work-b/z.txt", "work-b/c.txt", "away.txt"] {
        assert!(read_file(&profile, gone).is_none(), "{gone} must not exist");
    }
    assert!(!profile.root.join("work-b").join("sub").exists());

    // Reading is not blocked, a copy out of a booked folder is a read, free paths are free.
    s.call(&c, "file_read", json!({ "path": "work-b/a.txt" }))
        .await
        .expect("reading a booked file");
    s.call(
        &c,
        "file_copy",
        json!({ "source": "work-b/a.txt", "destination": "copy-out.txt" }),
    )
    .await
    .expect("copying out of a booked folder");
    put(&mut s, &c, "free/own.txt").await.expect("a free path");

    // The holder writes freely.
    put(&mut s, &b, "solo.txt")
        .await
        .expect("the holder writes its file");
    put(&mut s, &b, "work-b/new.txt")
        .await
        .expect("the holder writes in its folder");
    assert_eq!(read_file(&profile, "solo.txt").as_deref(), Some("changed"));

    // The booking is kept across a restart of the server.
    s.stop().await;
    let mut s = profile.launch(T0 + 1_000, V2, false).await;
    assert_leased(
        put(&mut s, &c, "work-b/again.txt").await,
        "file_write after a restart",
        &marks,
    );
    s.stop().await;
}

/// AC6 (FR-9): the booking ends when the report is handed in, when the token is revoked and when
/// the room is closed.
#[tokio::test]
async fn a_booking_ends_with_the_report_a_revoked_token_and_a_closed_room() {
    let profile = Profile::new("lease-end");
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("le-coord").await;
    let b = s.token("le-b").await;
    let e = s.token("le-e").await;
    let f = s.token("le-f").await;
    let c = s.token("le-c").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 3).await;
    join_all(
        &mut s,
        room,
        code_coord,
        &coord,
        &[(&b, &roles[0]), (&e, &roles[1]), (&f, &roles[2])],
    )
    .await;
    for (id, who, path) in [(1, &b, "pb.txt"), (2, &e, "pe.txt"), (3, &f, "pf.txt")] {
        s.call(
            &coord,
            "room_assign",
            json!({ "room": room, "id": id, "to": who.name, "brief": BRIEF, "paths": [path] }),
        )
        .await
        .expect("assign with a path");
    }
    for path in ["pb.txt", "pe.txt", "pf.txt"] {
        assert_leased(put(&mut s, &c, path).await, path, &[]);
    }

    // The report of B frees pb.txt only.
    s.call(&b, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("B acks");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 1, "body": "done" }),
    )
    .await
    .expect("B reports");
    put(&mut s, &c, "pb.txt")
        .await
        .expect("pb.txt is free after the report");
    assert_leased(
        put(&mut s, &c, "pe.txt").await,
        "pe.txt after B reported",
        &[],
    );

    // The revoked token of E frees pe.txt only.
    let revoked = s
        .control(json!({ "type": "token:revoke", "id": e.id }))
        .await;
    assert_eq!(revoked["ok"], true, "token:revoke: {}", shown(&revoked));
    put(&mut s, &c, "pe.txt")
        .await
        .expect("pe.txt is free after the revoke");
    assert_leased(
        put(&mut s, &c, "pf.txt").await,
        "pf.txt before the room closes",
        &[],
    );

    // The closed room frees the rest.
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "room:close: {}", shown(&closed));
    put(&mut s, &c, "pf.txt")
        .await
        .expect("pf.txt is free after the close");
    s.stop().await;
}

/// AC6 (FR-9): five minutes without a call of the holder end the booking, mark the task `stalled`
/// and keep it from being accepted until the holder is back with `room_ack`.
#[tokio::test]
async fn five_idle_minutes_end_the_booking_and_a_stalled_task_is_not_accepted() {
    let profile = Profile::new("lease-idle");
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("li-coord").await;
    let b = s.token("li-b").await;
    let c = s.token("li-c").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 1).await;
    join_all(&mut s, room, code_coord, &coord, &[(&b, &roles[0])]).await;
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": b.name, "brief": BRIEF, "paths": ["pb.txt"] }),
    )
    .await
    .expect("assign with a path");
    s.call(&b, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("B acks");

    profile.set_clock(T0 + 299_000);
    assert_leased(put(&mut s, &c, "pb.txt").await, "pb.txt after 299 s", &[]);

    profile.set_clock(T0 + 301_000);
    put(&mut s, &c, "pb.txt")
        .await
        .expect("the booking ended after 301 s");
    let board = s
        .call(&coord, "room_board", json!({ "room": room }))
        .await
        .expect("the board");
    let (board, _) = parse_room_answer(&board, "board", &[]);
    let held = board["members"][0]["tasks"][0].clone();
    assert_eq!(held["stalled"], true, "the task is stalled: {board}");

    // The work of a stalled task is not taken, the holder's `room_ack` brings it back.
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 1, "body": "late" }),
    )
    .await
    .expect("B reports late");
    let refused = s
        .control(json!({ "type": "room:accept", "room": room, "id": 1 }))
        .await;
    assert_eq!(
        refused["ok"],
        false,
        "a stalled task must not be accepted: {}",
        shown(&refused)
    );
    assert_eq!(refused["error"], "STALLED", "{}", shown(&refused));
    s.call(&b, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("B is back");
    let accepted = s
        .control(json!({ "type": "room:accept", "room": room, "id": 1 }))
        .await;
    assert_eq!(
        accepted["ok"],
        true,
        "accepted after the holder came back: {}",
        shown(&accepted)
    );
    s.stop().await;
}

/// FR-8, FR-9: a path already booked is `CONFLICT`, more than 16 paths are `INVALID`, a path outside
/// the allowed area is refused, and a room holds 64 bookings, then `LIMIT`.
#[tokio::test]
async fn a_booked_path_a_wrong_path_and_too_many_paths_are_refused_when_the_task_is_given() {
    let profile = Profile::new("lease-limits");
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("ll-coord").await;
    let b = s.token("ll-b").await;
    let e = s.token("ll-e").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    join_all(
        &mut s,
        room,
        code_coord,
        &coord,
        &[(&b, &roles[0]), (&e, &roles[1])],
    )
    .await;
    let assign = |id: u64, to: &str, paths: Value| json!({ "room": room, "id": id, "to": to, "brief": BRIEF, "paths": paths });
    s.call(&coord, "room_assign", assign(1, &b.name, json!(["p1"])))
        .await
        .expect("the first booking");
    let clash = s
        .call(
            &coord,
            "room_assign",
            assign(2, &e.name, json!(["p1/inner.txt"])),
        )
        .await
        .expect_err("a path inside a booked folder");
    assert!(clash.starts_with("CONFLICT"), "{clash}");
    let clash = s
        .call(&coord, "room_assign", assign(2, &e.name, json!(["p1"])))
        .await
        .expect_err("the same path");
    assert!(clash.starts_with("CONFLICT"), "{clash}");
    let many: Vec<String> = (0..17).map(|i| format!("m{i}.txt")).collect();
    let wrong = s
        .call(&coord, "room_assign", assign(2, &e.name, json!(many)))
        .await
        .expect_err("17 paths");
    assert!(wrong.starts_with("INVALID"), "{wrong}");
    let outside = s
        .call(
            &coord,
            "room_assign",
            assign(2, &e.name, json!(["..\\outside.txt"])),
        )
        .await
        .expect_err("a path outside the allowed area");
    assert!(!outside.starts_with("CONFLICT"), "{outside}");
    // The refused tasks left nothing behind: E still has no task.
    let own = s
        .call(&e, "room_board", json!({ "room": room }))
        .await
        .expect("E's board");
    assert_eq!(
        parse_room_answer(&own, "E board", &[]).0["tasks"],
        json!([])
    );

    // 64 bookings in a room: three tasks of 16 more after the first one, then LIMIT.
    for (id, base) in [(10_u64, "a"), (11, "b"), (12, "c"), (13, "d")] {
        let paths: Vec<String> = (0..16).map(|i| format!("{base}{i}.txt")).collect();
        let result = s
            .call(&coord, "room_assign", assign(id, &e.name, json!(paths)))
            .await;
        if id == 13 {
            let text = result.expect_err("the 65th booking");
            assert!(text.starts_with("LIMIT"), "{text}");
        } else {
            result.unwrap_or_else(|e| panic!("task {id} within the limit: {e}"));
        }
    }
    s.stop().await;
}

/// AC6 (FR-9): every call of the holder, of a file tool and of a room tool, keeps its bookings for
/// five more minutes; five minutes after the last call they end.
#[tokio::test]
async fn a_call_of_the_holder_keeps_the_booking_for_five_more_minutes() {
    let profile = Profile::new("lease-keep");
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("lk-coord").await;
    let b = s.token("lk-b").await;
    let c = s.token("lk-c").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 1).await;
    join_all(&mut s, room, code_coord, &coord, &[(&b, &roles[0])]).await;
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": b.name, "brief": BRIEF, "paths": ["pb.txt"] }),
    )
    .await
    .expect("assign with a path");

    // A file tool call of the holder at 200 s, a room tool call at 400 s.
    profile.set_clock(T0 + 200_000);
    put(&mut s, &b, "b-own.txt")
        .await
        .expect("the holder writes a free file");
    profile.set_clock(T0 + 400_000);
    assert_leased(
        put(&mut s, &c, "pb.txt").await,
        "pb.txt 200 s after a file call",
        &[],
    );
    s.call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("the holder calls a room tool");
    profile.set_clock(T0 + 650_000);
    assert_leased(
        put(&mut s, &c, "pb.txt").await,
        "pb.txt 250 s after a room call",
        &[],
    );

    // 301 s after the last call the booking has ended.
    profile.set_clock(T0 + 701_000);
    put(&mut s, &c, "pb.txt")
        .await
        .expect("the booking ended 301 s after the last call");
    s.stop().await;
}
