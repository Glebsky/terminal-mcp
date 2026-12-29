//! SPEC-021-rooms-2 task 7, FR-17 and AC13: every member of a room works in the folder the
//! coordinator gave it in `room_assign`: relative paths, commands and background jobs start there;
//! revoking a seat or closing the room stops only the jobs of the members it ends.
//!
//! The browser context of a member (FR-17) is covered by the last test, which starts a real browser.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_context`.

mod common;

use common::*;
use serde_json::json;
use std::time::Duration;

const GOAL: &str = "Работа в своих папках goal-7c21";
const BRIEF: &str = "Задание для исполнителя brief-4b09";
const V2: &[(&str, &str)] = &[("TOOLS_V2", "on")];
/// The browser of the server needs the real profile of the user; the other tests get an empty one.
fn with_real_home() -> Vec<(&'static str, &'static str)> {
    let real: &'static str = Box::leak(
        std::env::var("USERPROFILE")
            .unwrap_or_default()
            .into_boxed_str(),
    );
    let mut settings = V2.to_vec();
    settings.push(("USERPROFILE", real));
    settings
}

fn read_file(profile: &Profile, path: &str) -> Option<String> {
    std::fs::read_to_string(profile.root.join(path)).ok()
}

fn lines(profile: &Profile, path: &str) -> usize {
    read_file(profile, path).map_or(0, |text| text.lines().count())
}

async fn put(s: &mut Server, who: &Agent, path: &str, text: &str) -> Result<String, String> {
    s.call(who, "file_write", json!({ "path": path, "data": text }))
        .await
}

async fn assign(
    s: &mut Server,
    coord: &Agent,
    room: u64,
    id: u64,
    to: &Agent,
    folder: &str,
) -> Result<String, String> {
    s.call(
        coord,
        "room_assign",
        json!({ "room": room, "id": id, "to": to.name, "brief": BRIEF, "folder": folder }),
    )
    .await
}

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

/// AC13 (FR-17): the same relative path is two different files, a command starts in the folder of
/// its member, an absolute path is what it was, the folder survives a restart and the end of the
/// room gives the shared folder back.
#[tokio::test]
async fn every_member_works_in_the_folder_it_was_given() {
    let profile = Profile::new("ctx-folders");
    std::fs::create_dir_all(profile.root.join("ctx-alpha")).unwrap();
    std::fs::create_dir_all(profile.root.join("ctx-beta")).unwrap();
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("cx-coord").await;
    let a = s.token("cx-a").await;
    let b = s.token("cx-b").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    join_all(
        &mut s,
        code_coord,
        &coord,
        &[(&a, &roles[0]), (&b, &roles[1])],
    )
    .await;
    assign(&mut s, &coord, room, 1, &a, "ctx-alpha")
        .await
        .expect("A gets its folder");
    assign(&mut s, &coord, room, 2, &b, "ctx-beta")
        .await
        .expect("B gets its folder");

    put(&mut s, &a, "same.txt", "from-a")
        .await
        .expect("A writes");
    put(&mut s, &b, "same.txt", "from-b")
        .await
        .expect("B writes");
    assert_eq!(
        read_file(&profile, "ctx-alpha/same.txt").as_deref(),
        Some("from-a")
    );
    assert_eq!(
        read_file(&profile, "ctx-beta/same.txt").as_deref(),
        Some("from-b")
    );
    assert!(
        read_file(&profile, "same.txt").is_none(),
        "nothing lands in the shared folder"
    );

    // A command starts in the folder of the member, and `file_read` finds the file there.
    let leaf = "(Get-Location).Path | Split-Path -Leaf";
    let at_a = s
        .call(&a, "terminal_execute", json!({ "command": leaf }))
        .await
        .expect("A runs");
    assert!(
        at_a.contains("ctx-alpha") && !at_a.contains("ctx-beta"),
        "A started in: {at_a}"
    );
    let at_b = s
        .call(&b, "terminal_execute", json!({ "command": leaf }))
        .await
        .expect("B runs");
    assert!(
        at_b.contains("ctx-beta") && !at_b.contains("ctx-alpha"),
        "B started in: {at_b}"
    );
    let read = s
        .call(&a, "file_read", json!({ "path": "same.txt" }))
        .await
        .expect("A reads");
    assert!(read.contains("from-a"), "{read}");

    // The coordinator has no folder of its own, an absolute path is what it was.
    put(&mut s, &coord, "coord.txt", "from-coord")
        .await
        .expect("the coordinator writes");
    assert_eq!(
        read_file(&profile, "coord.txt").as_deref(),
        Some("from-coord")
    );
    let absolute = profile.root.join("abs.txt");
    put(&mut s, &a, &absolute.to_string_lossy(), "abs")
        .await
        .expect("an absolute path");
    assert_eq!(read_file(&profile, "abs.txt").as_deref(), Some("abs"));

    // The folder is kept across a restart.
    s.stop().await;
    let mut s = profile.launch(T0 + 1_000, V2, false).await;
    put(&mut s, &a, "after.txt", "restart")
        .await
        .expect("A writes after a restart");
    assert_eq!(
        read_file(&profile, "ctx-alpha/after.txt").as_deref(),
        Some("restart")
    );

    // The end of the room gives the shared folder back.
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "room:close: {}", shown(&closed));
    put(&mut s, &a, "closed.txt", "free")
        .await
        .expect("A writes after the close");
    assert_eq!(read_file(&profile, "closed.txt").as_deref(), Some("free"));
    assert!(read_file(&profile, "ctx-alpha/closed.txt").is_none());
    s.stop().await;
}

/// FR-17: a folder that does not exist or leaves the allowed area is refused when the task is
/// given, and the task is not given.
#[tokio::test]
async fn a_wrong_folder_is_refused_when_the_task_is_given() {
    let profile = Profile::new("ctx-wrong");
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("cw-coord").await;
    let a = s.token("cw-a").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 1).await;
    join_all(&mut s, code_coord, &coord, &[(&a, &roles[0])]).await;
    for folder in ["no-such-folder", "..\\outside", "C:\\Windows"] {
        let refused = assign(&mut s, &coord, room, 1, &a, folder).await;
        assert!(refused.is_err(), "{folder} must be refused: {refused:?}");
    }
    let board = s
        .call(&coord, "room_board", json!({ "room": room }))
        .await
        .expect("the board");
    let (board, _) = parse_room_answer(&board, "board", &[]);
    assert_eq!(board["members"][0]["tasks"], json!([]), "{board}");
    put(&mut s, &a, "free.txt", "x")
        .await
        .expect("A still writes in the shared folder");
    assert_eq!(read_file(&profile, "free.txt").as_deref(), Some("x"));
    s.stop().await;
}

async fn start_ticker(s: &mut Server, who: &Agent) {
    let command =
        "while ($true) { Add-Content -Path tick.txt -Value x; Start-Sleep -Milliseconds 100 }";
    s.call(who, "job_start", json!({ "command": command }))
        .await
        .unwrap_or_else(|e| panic!("{} starts a job: {e}", who.name));
}

async fn settle(profile: &Profile, paths: &[&str]) {
    for _ in 0..400 {
        if paths.iter().all(|p| lines(profile, p) >= 3) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the jobs did not start in 40 s: {paths:?}");
}

/// AC13 (FR-17): a job starts in the folder of its member; a revoked seat stops its jobs and not
/// the jobs of the others; the closed room stops the rest.
#[tokio::test]
async fn a_revoked_seat_and_a_closed_room_stop_only_the_jobs_of_their_members() {
    let profile = Profile::new("ctx-jobs");
    std::fs::create_dir_all(profile.root.join("ctx-alpha")).unwrap();
    std::fs::create_dir_all(profile.root.join("ctx-beta")).unwrap();
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("cj-coord").await;
    let a = s.token("cj-a").await;
    let b = s.token("cj-b").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    join_all(
        &mut s,
        code_coord,
        &coord,
        &[(&a, &roles[0]), (&b, &roles[1])],
    )
    .await;
    assign(&mut s, &coord, room, 1, &a, "ctx-alpha")
        .await
        .expect("A gets its folder");
    assign(&mut s, &coord, room, 2, &b, "ctx-beta")
        .await
        .expect("B gets its folder");
    start_ticker(&mut s, &a).await;
    start_ticker(&mut s, &b).await;
    settle(&profile, &["ctx-alpha/tick.txt", "ctx-beta/tick.txt"]).await;
    assert!(
        read_file(&profile, "tick.txt").is_none(),
        "jobs start in the folders of their members"
    );

    let revoked = s
        .control(json!({ "type": "token:revoke", "id": a.id }))
        .await;
    assert_eq!(revoked["ok"], true, "token:revoke: {}", shown(&revoked));
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let (stopped, running) = (
        lines(&profile, "ctx-alpha/tick.txt"),
        lines(&profile, "ctx-beta/tick.txt"),
    );
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(
        lines(&profile, "ctx-alpha/tick.txt"),
        stopped,
        "the job of the revoked seat still runs"
    );
    assert!(
        lines(&profile, "ctx-beta/tick.txt") > running,
        "the job of B must keep running"
    );

    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "room:close: {}", shown(&closed));
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let ended = lines(&profile, "ctx-beta/tick.txt");
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(
        lines(&profile, "ctx-beta/tick.txt"),
        ended,
        "the job of B outlived the room"
    );
    s.stop().await;
}

/// FR-17: a member whose seat the owner took away (`room:revoke`) is back in the shared folder,
/// and its background jobs end.
#[tokio::test]
async fn a_seat_taken_away_gives_the_shared_folder_back() {
    let profile = Profile::new("ctx-seat");
    std::fs::create_dir_all(profile.root.join("ctx-alpha")).unwrap();
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("cs-coord").await;
    let a = s.token("cs-a").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 1).await;
    join_all(&mut s, code_coord, &coord, &[(&a, &roles[0])]).await;
    assign(&mut s, &coord, room, 1, &a, "ctx-alpha")
        .await
        .expect("A gets its folder");
    put(&mut s, &a, "in.txt", "in")
        .await
        .expect("A writes in its folder");
    assert_eq!(
        read_file(&profile, "ctx-alpha/in.txt").as_deref(),
        Some("in")
    );
    start_ticker(&mut s, &a).await;
    settle(&profile, &["ctx-alpha/tick.txt"]).await;

    let taken = s
        .control(json!({ "type": "room:revoke", "room": room, "token": a.id }))
        .await;
    assert_eq!(taken["ok"], true, "room:revoke: {}", shown(&taken));
    put(&mut s, &a, "out.txt", "out")
        .await
        .expect("A writes after the revoke");
    assert_eq!(read_file(&profile, "out.txt").as_deref(), Some("out"));
    assert!(read_file(&profile, "ctx-alpha/out.txt").is_none());
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let ended = lines(&profile, "ctx-alpha/tick.txt");
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(
        lines(&profile, "ctx-alpha/tick.txt"),
        ended,
        "the job of the seat still runs"
    );
    s.stop().await;
}
/// AC13: without a room a token works as it did: one shared folder.
#[tokio::test]
async fn without_the_swarm_a_token_keeps_the_shared_folder() {
    let profile = Profile::new("ctx-off");
    let mut s = profile.launch(T0, V2, true).await;
    let a = s.token("co-a").await;
    put(&mut s, &a, "plain.txt", "x").await.expect("a write");
    assert_eq!(read_file(&profile, "plain.txt").as_deref(), Some("x"));
    s.stop().await;
}

/// AC13 (FR-17), the browser: members share one browser but not their tabs. What a member opens is
/// listed to it alone; a member that closes its browser closes only its own tabs; a caller that is no
/// member sees none of theirs.
#[tokio::test]
async fn members_share_one_browser_but_not_their_tabs() {
    let profile = Profile::new("ctx-browser");
    let page = |name: &str, title: &str| {
        let path = profile.root.join(name);
        std::fs::write(
            &path,
            format!("<html><head><title>{title}</title></head><body>x</body></html>"),
        )
        .unwrap();
        url::Url::from_file_path(&path).unwrap().to_string()
    };
    let alpha = page("alpha.html", "tab-alpha-5d1e");
    let beta = page("beta.html", "tab-beta-8a2c");
    let mut s = profile.launch(T0, &with_real_home(), false).await;
    let coord = s.token("bx-coord").await;
    let a = s.token("bx-a").await;
    let b = s.token("bx-b").await;
    let outsider = s.token("bx-out").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 2).await;
    let _ = room;
    join_all(
        &mut s,
        code_coord,
        &coord,
        &[(&a, &roles[0]), (&b, &roles[1])],
    )
    .await;

    s.call(
        &a,
        "browser_open",
        json!({ "url": alpha, "headless": true }),
    )
    .await
    .expect("A opens its page");
    s.call(&b, "browser_open", json!({ "url": beta, "headless": true }))
        .await
        .expect("B opens its page in the same browser");

    let tabs_a = s
        .call(&a, "browser_list_tabs", json!({}))
        .await
        .expect("A lists");
    assert!(
        tabs_a.contains("tab-alpha-5d1e") && !tabs_a.contains("tab-beta-8a2c"),
        "A sees: {tabs_a}"
    );
    let tabs_b = s
        .call(&b, "browser_list_tabs", json!({}))
        .await
        .expect("B lists");
    assert!(
        tabs_b.contains("tab-beta-8a2c") && !tabs_b.contains("tab-alpha-5d1e"),
        "B sees: {tabs_b}"
    );
    let tabs_o = s
        .call(&outsider, "browser_list_tabs", json!({}))
        .await
        .expect("the outsider lists");
    assert!(
        !tabs_o.contains("tab-alpha-5d1e") && !tabs_o.contains("tab-beta-8a2c"),
        "a caller that is no member sees: {tabs_o}"
    );

    // A closes its browser: its tabs go, the tabs of B and the browser stay.
    s.call(&a, "browser_close", json!({}))
        .await
        .expect("A closes");
    let tabs_b = s
        .call(&b, "browser_list_tabs", json!({}))
        .await
        .expect("B lists again");
    assert!(
        tabs_b.contains("tab-beta-8a2c"),
        "B keeps its tab: {tabs_b}"
    );
    let tabs_a = s
        .call(&a, "browser_list_tabs", json!({}))
        .await
        .expect("A lists again");
    assert!(
        !tabs_a.contains("tab-alpha-5d1e"),
        "A's tab is gone: {tabs_a}"
    );
    s.stop().await;
}

/// FR-17: what a member changes is recorded in the history under a label of its own, what a caller that
/// is no member changes under the label of the process.
#[tokio::test]
async fn what_a_member_changes_is_recorded_under_its_own_label() {
    let profile = Profile::new("ctx-history");
    let mut s = profile
        .launch(T0, &[("TOOLS_V2", "on"), ("HISTORY", "on")], false)
        .await;
    let coord = s.token("hx-coord").await;
    let a = s.token("hx-a").await;
    let outsider = s.token("hx-out").await;
    let (_room, code_coord, roles) = s.open_phrases(GOAL, 1).await;
    join_all(&mut s, code_coord, &coord, &[(&a, &roles[0])]).await;
    put(&mut s, &a, "by-member.txt", "one")
        .await
        .expect("the member writes");
    put(&mut s, &outsider, "by-outsider.txt", "two")
        .await
        .expect("the outsider writes");
    let listed = s.control(json!({ "type": "history:list" })).await;
    assert_eq!(listed["ok"], true, "{listed}");
    let items = listed["items"].as_array().expect("a list").clone();
    let session_of = |what: &str| {
        items
            .iter()
            .find(|item| item.to_string().contains(what))
            .map(|item| item["session"].as_str().unwrap_or_default().to_owned())
            .unwrap_or_else(|| panic!("no record of {what} in {listed}"))
    };
    let member = session_of("by-member.txt");
    let other = session_of("by-outsider.txt");
    assert!(member.contains(&a.id), "the label of the member: {member}");
    assert!(
        !other.contains(&a.id) && !other.contains("member"),
        "the outsider: {other}"
    );
    s.stop().await;
}

/// FR-17: a folder that a worker is refused (here the data of the server, inside the allowed area)
/// is refused to a member when the task is given, and a plain project folder is not.
#[tokio::test]
async fn a_folder_a_worker_is_refused_is_refused_to_a_member_too() {
    let profile = Profile::new("ctx-forbidden");
    let data = profile.appdata.join("MCP Terminal Data").join("inner");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(profile.root.join("ctx-plain")).unwrap();
    let mut s = profile.launch(T0, V2, false).await;
    let coord = s.token("cf-coord").await;
    let a = s.token("cf-a").await;
    let (room, code_coord, roles) = s.open_phrases(GOAL, 1).await;
    join_all(&mut s, code_coord, &coord, &[(&a, &roles[0])]).await;
    let refused = assign(&mut s, &coord, room, 1, &a, &data.to_string_lossy()).await;
    assert!(
        refused.is_err(),
        "the data of the server must be refused: {refused:?}"
    );
    assign(&mut s, &coord, room, 1, &a, "ctx-plain")
        .await
        .expect("a plain project folder is given");
    s.stop().await;
}
