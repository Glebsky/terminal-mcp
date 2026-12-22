//! SPEC-021-rooms-3 FR-1, FR-2, FR-3 and AC1, AC2: one phrase for every member of a room. The code is
//! shared and works for as many seats as the room has roles; every new token takes the next free role by
//! name, the same token joining again keeps its seat, and when the seats are gone the code is refused.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_shared`.

mod common;

use common::*;
use serde_json::{Value, json};

const GOAL: &str = "Проверить общую фразу goal-5d3a";
const ROLES: [&str; 3] = ["Тестировщик", "Ревьюер", "Автор"];

fn board_of(text: &str, label: &str) -> Value {
    parse_room_answer(text, label, &[]).0
}

fn role_of(board: &Value, name: &str) -> String {
    board["members"]
        .as_array()
        .unwrap_or_else(|| panic!("the board lists no members: {board}"))
        .iter()
        .find(|m| m["name"] == name)
        .unwrap_or_else(|| panic!("{name} is not on the board: {board}"))["role"]
        .as_str()
        .expect("a role")
        .to_owned()
}

async fn open_shared(s: &mut Server) -> (u64, String, String, Value) {
    let opened = s
        .control(json!({ "type": "room:open", "goal": GOAL, "roles": ROLES, "shared": true, "lang": "ru" }))
        .await;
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

/// AC1 (FR-1, FR-2): one code, three seats. Three tokens take the roles in order, a token that joins again
/// keeps its seat, the fourth token is refused, and the phrase carries neither the goal nor a role name of
/// another room.
#[tokio::test]
async fn one_shared_code_seats_each_new_token_in_the_next_free_role_until_the_seats_are_gone() {
    let profile = Profile::new("shared");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("sh-coord").await;
    let a = s.token("sh-a").await;
    let b = s.token("sh-b").await;
    let c = s.token("sh-c").await;
    let d = s.token("sh-d").await;
    let (room, code_coord, code, opened) = open_shared(&mut s).await;

    let phrase = opened["members"]["phrase"]
        .as_str()
        .expect("a phrase for the members");
    assert!(
        phrase.contains(&code) && phrase.contains("room_join"),
        "the phrase: {phrase}"
    );
    assert!(
        !phrase.contains("goal-5d3a"),
        "a phrase never carries the goal: {phrase}"
    );
    assert!(
        opened["roles"].as_array().is_none_or(|r| r.is_empty()),
        "one code replaces the phrase of each role"
    );
    assert_eq!(
        opened["members"]["seats"],
        json!(ROLES),
        "the roles in order"
    );

    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.call(&a, "room_join", json!({ "code": code }))
        .await
        .expect("A takes the first seat");
    // The same token again while the code still works: the same seat, no second one.
    s.call(&a, "room_join", json!({ "code": code }))
        .await
        .expect("a token that joined keeps its seat");
    for who in [&b, &c] {
        s.call(who, "room_join", json!({ "code": code }))
            .await
            .unwrap_or_else(|e| panic!("{} takes a seat: {e}", who.name));
    }
    // All seats are taken: the code is spent, and a member that lost its context comes back by the room.
    s.call(&a, "room_join", json!({ "room": room }))
        .await
        .expect("a member recovers its seat by the room number");
    assert!(
        s.call(&d, "room_join", json!({ "code": code }))
            .await
            .is_err(),
        "the fourth token finds no free seat"
    );

    let text = s
        .call(&coord, "room_board", json!({ "room": room }))
        .await
        .expect("the board");
    let board = board_of(&text, "shared board");
    assert_eq!(
        board["members"].as_array().map(Vec::len),
        Some(3),
        "three seats: {board}"
    );
    for (who, role) in [(&a, ROLES[0]), (&b, ROLES[1]), (&c, ROLES[2])] {
        assert_eq!(
            role_of(&board, &who.name),
            role,
            "{} takes the next free role",
            who.name
        );
    }
    s.stop().await;
}

/// AC2 (FR-3): the list of rooms shows the roles that are still free, in order, and none once all are taken.
#[tokio::test]
async fn the_room_list_shows_the_roles_that_are_still_free() {
    let profile = Profile::new("shared-free");
    let mut s = profile.launch(T0, &[], false).await;
    let a = s.token("sf-a").await;
    let b = s.token("sf-b").await;
    let c = s.token("sf-c").await;
    let (_, _, code, _) = open_shared(&mut s).await;

    let free = |listed: &Value| listed["rooms"][0]["free"].clone();
    let listed = s.control(json!({ "type": "room:list" })).await;
    assert_eq!(
        free(&listed),
        json!(ROLES),
        "nobody sat down yet: {}",
        shown(&listed)
    );
    s.call(&a, "room_join", json!({ "code": code }))
        .await
        .expect("A joins");
    let listed = s.control(json!({ "type": "room:list" })).await;
    assert_eq!(
        free(&listed),
        json!([ROLES[1], ROLES[2]]),
        "one seat taken: {}",
        shown(&listed)
    );
    for who in [&b, &c] {
        s.call(who, "room_join", json!({ "code": code }))
            .await
            .expect("joins");
    }
    let listed = s.control(json!({ "type": "room:list" })).await;
    assert_eq!(free(&listed), json!([]), "all taken: {}", shown(&listed));
    s.stop().await;
}

/// AC4 (FR-5): the codes of `room:open` outlive ten minutes: a millisecond before a week they still bind, and at a
/// week they are refused.
#[tokio::test]
async fn the_codes_of_an_open_room_live_a_week_and_not_ten_minutes() {
    const DAY: u64 = 7 * 24 * 60 * 60 * 1000;
    let profile = Profile::new("shared-day");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("day-coord").await;
    let a = s.token("day-a").await;
    let b = s.token("day-b").await;
    let (_room, code_coord, code, opened) = open_shared(&mut s).await;
    assert_eq!(
        opened["expires_in_minutes"],
        10080,
        "the remaining minutes: {}",
        shown(&opened)
    );
    profile.set_clock(T0 + 11 * 60 * 1000);
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins after ten minutes");
    profile.set_clock(T0 + DAY - 1);
    s.call(&a, "room_join", json!({ "code": code }))
        .await
        .expect("a millisecond before a week the shared code binds");
    profile.set_clock(T0 + DAY);
    let late = s.call(&b, "room_join", json!({ "code": code })).await;
    assert!(
        late.as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "at a week the code is refused: {late:?}"
    );
    s.stop().await;
}

/// AC5 (FR-6): the codes of `room:open` outlive a restart of the server: a seat taken stays taken, the shared code
/// still binds the next token, the spent coordinator code stays spent. Only hashes are kept, in a file of their
/// own beside the folder of the rooms: never a code, and nothing of it in the folder of the rooms.
#[tokio::test]
async fn the_codes_of_an_open_room_survive_a_restart_and_only_their_hashes_are_kept() {
    let profile = Profile::new("shared-restart");
    let mut s = profile.launch(T0, &[], false).await;
    let coord = s.token("rs-coord").await;
    let a = s.token("rs-a").await;
    let b = s.token("rs-b").await;
    let c = s.token("rs-c").await;
    let (_room, code_coord, code, _opened) = open_shared(&mut s).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("the coordinator joins");
    s.call(&a, "room_join", json!({ "code": code }))
        .await
        .expect("A takes the first seat");
    s.stop().await;

    let mut s = profile.launch(T0 + 60_000, &[], false).await;
    let listed = s.control(json!({ "type": "room:list" })).await;
    assert_eq!(
        listed["rooms"][0]["free"],
        json!([ROLES[1], ROLES[2]]),
        "the seat of A is still taken after the restart: {}",
        shown(&listed)
    );
    s.call(&b, "room_join", json!({ "code": code }))
        .await
        .expect("after the restart the shared code still binds");
    let spent = s.call(&c, "room_join", json!({ "code": code_coord })).await;
    assert!(
        spent
            .as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "the coordinator code was spent before the restart: {spent:?}"
    );

    let file = profile
        .rooms()
        .parent()
        .expect("the data folder")
        .join("room-invites.json");
    let text = std::fs::read_to_string(&file)
        .unwrap_or_else(|e| panic!("the hashes are not kept in {}: {e}", file.display()));
    assert!(
        text.contains(&sha256(&code)),
        "the hash of the shared code is kept"
    );
    assert!(
        !text.contains(&code) && !text.contains(&code_coord),
        "a code itself is never kept"
    );
    for (path, content) in profile.kept() {
        assert!(
            !content.contains(&sha256(&code)),
            "the folder of the rooms holds a hash of a code: {}",
            path.display()
        );
    }
    s.stop().await;
}
