//! SPEC-021-rooms-2 AC10 from outside: the whole step 4.2 in one run on a throwaway profile and a real
//! server process. Three clients get a phrase from the owner's `room:open` and only join with its code, the
//! coordinator hands out tasks with folders and booked paths, two executors work side by side in their
//! folders, a fourth token that never joined reads nothing of the room and writes nothing that is booked,
//! the reports are delivered and read back, the acceptance frees the paths and the closed room is closed
//! for everyone. No fixture room and no listing of tools instead of a delivered report.
//!
//! This is the automatic stand-in of the acceptance by real clients (Claude, Cursor and so on): it proves
//! the server side, not what a real model does with the phrase. Run:
//! `cargo test --locked -p mcp-terminal-server --test swarm_accept`.

mod common;

use common::*;
use serde_json::json;

const GOAL: &str = "Whole run goal-acc1";
const BRIEF_A: &str = "Write the shared file brief-acc-a";
const BRIEF_B: &str = "Write your own file brief-acc-b";
const REPORT_A: &str = "report-from-a-5f21";
const REPORT_B: &str = "report-from-b-9c07";

fn read_file(profile: &Profile, path: &str) -> Option<String> {
    std::fs::read_to_string(profile.root.join(path)).ok()
}

async fn write(s: &mut Server, who: &Agent, path: &str, data: &str) -> Result<String, String> {
    s.call(who, "file_write", json!({ "path": path, "data": data }))
        .await
}

fn leased(answer: &Result<String, String>, what: &str) {
    let text = answer.as_ref().expect_err(what);
    assert!(text.contains("FILE_LEASED"), "{what}: {text}");
    let lower = text.to_lowercase();
    assert!(
        !lower.contains("room") && !lower.contains("acc-"),
        "{what}: the refusal tells too much: {text}"
    );
}

#[tokio::test]
async fn three_clients_one_outsider_and_the_whole_step_in_one_run() {
    let profile = Profile::new("accept");
    std::fs::create_dir_all(profile.root.join("acc-a")).unwrap();
    std::fs::create_dir_all(profile.root.join("acc-b")).unwrap();
    let mut s = profile.launch(T0, &[], false).await;
    let (coord, a, b, outsider) = (
        s.token("acc-coord").await,
        s.token("acc-a").await,
        s.token("acc-b").await,
        s.token("acc-out").await,
    );

    // The owner's panel: one room, a phrase for the coordinator and one for each role. A phrase tells the
    // agent what to do and never carries the goal.
    let opened = s
        .control(json!({ "type": "room:open", "goal": GOAL, "roles": 2, "lang": "en" }))
        .await;
    assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
    let phrases: Vec<String> = std::iter::once(opened["phrase"].as_str().unwrap().to_owned())
        .chain(
            opened["roles"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["phrase"].as_str().unwrap().to_owned()),
        )
        .collect();
    assert_eq!(phrases.len(), 3);
    for phrase in &phrases {
        assert!(
            phrase.contains("room_join")
                && phrase.contains("next:")
                && phrase.contains("room_wait"),
            "{phrase}"
        );
        assert!(
            !phrase.contains("goal-acc1"),
            "the goal must not enter a phrase: {phrase}"
        );
    }
    let room = opened["room"].as_u64().unwrap();
    let code = |v: &serde_json::Value| v.as_str().unwrap().to_owned();
    let (code_coord, code_a, code_b) = (
        code(&opened["code"]),
        code(&opened["roles"][0]["code"]),
        code(&opened["roles"][1]["code"]),
    );

    // Each client's first call is the room_join of its phrase; a wrong code and a spent code are refused.
    assert!(
        s.call(&outsider, "room_join", json!({ "code": "not-a-code" }))
            .await
            .is_err()
    );
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("A joins");
    s.call(&b, "room_join", json!({ "code": code_b }))
        .await
        .expect("B joins");
    assert!(
        s.call(&outsider, "room_join", json!({ "code": code_a }))
            .await
            .is_err(),
        "a spent code must not let a fourth token in"
    );

    // The coordinator hands out two tasks with a folder each and a booked path each.
    for (id, to, brief, folder, path) in [
        (1, &a, BRIEF_A, "acc-a", "acc-a/shared.txt"),
        (2, &b, BRIEF_B, "acc-b", "acc-b/own.txt"),
    ] {
        s.call(
            &coord,
            "room_assign",
            json!({ "room": room, "id": id, "to": to.name, "brief": brief, "folder": folder, "paths": [path] }),
        )
        .await
        .unwrap_or_else(|e| panic!("assign {id}: {e}"));
    }
    for (who, id) in [(&a, 1), (&b, 2)] {
        s.call(who, "room_ack", json!({ "room": room, "id": id }))
            .await
            .expect("ack");
    }

    // Side by side: the same relative name lands in each one's own folder.
    write(&mut s, &a, "shared.txt", "from a")
        .await
        .expect("A writes in its folder");
    write(&mut s, &b, "own.txt", "from b")
        .await
        .expect("B writes in its folder");
    write(&mut s, &a, "second.txt", "a again")
        .await
        .expect("A writes again");
    write(&mut s, &b, "second.txt", "b again")
        .await
        .expect("B writes again");
    assert_eq!(
        read_file(&profile, "acc-a/second.txt").as_deref(),
        Some("a again")
    );
    assert_eq!(
        read_file(&profile, "acc-b/second.txt").as_deref(),
        Some("b again")
    );
    assert!(
        read_file(&profile, "second.txt").is_none(),
        "nothing may land in the shared folder"
    );

    // The fourth token reads nothing of the room and writes nothing that is booked; a peer cannot either.
    assert!(
        s.call(&outsider, "room_board", json!({ "room": room }))
            .await
            .is_err()
    );
    leased(
        &write(&mut s, &outsider, "acc-a/shared.txt", "x").await,
        "the outsider into A's booked file",
    );
    leased(
        // B's relative paths start in B's folder, so it names A's file by its absolute path.
        &write(
            &mut s,
            &b,
            profile
                .root
                .join("acc-a")
                .join("shared.txt")
                .to_str()
                .unwrap(),
            "x",
        )
        .await,
        "B into A's booked file",
    );
    assert_eq!(
        read_file(&profile, "acc-a/shared.txt").as_deref(),
        Some("from a")
    );
    write(&mut s, &outsider, "free-for-all.txt", "ok")
        .await
        .expect("an unbooked path stays free");

    // The reports are delivered and read back by the owner, and only then accepted.
    s.call(
        &a,
        "room_report",
        json!({ "room": room, "id": 1, "body": REPORT_A }),
    )
    .await
    .expect("A reports");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 2, "body": REPORT_B }),
    )
    .await
    .expect("B reports");
    for (id, body) in [(1, REPORT_A), (2, REPORT_B)] {
        let read = s
            .control(json!({ "type": "room:report", "room": room, "id": id }))
            .await;
        assert_eq!(read["ok"], true, "room:report {id}: {}", shown(&read));
        assert_eq!(read["body"], body, "the delivered report of task {id}");
        let accepted = s
            .control(json!({ "type": "room:accept", "room": room, "id": id }))
            .await;
        assert_eq!(
            accepted["ok"],
            true,
            "room:accept {id}: {}",
            shown(&accepted)
        );
    }
    // The report freed the paths.
    write(&mut s, &outsider, "acc-a/shared.txt", "after")
        .await
        .expect("the path is free after the report");

    // The closed room is closed for everyone; the working folders are the shared one again.
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "room:close: {}", shown(&closed));
    let after = s.call(&a, "room_board", json!({ "room": room })).await;
    assert!(
        after.as_ref().is_err_and(|e| e.contains("CLOSED")),
        "{after:?}"
    );
    write(&mut s, &a, "closed.txt", "c")
        .await
        .expect("A writes after the close");
    assert_eq!(
        read_file(&profile, "closed.txt").as_deref(),
        Some("c"),
        "back in the shared folder"
    );
    s.stop().await;
}
