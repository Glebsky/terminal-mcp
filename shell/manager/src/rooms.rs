//! SPEC-021-rooms-2 FR-10: the lines of the block "Комнаты" in the tray, made from the answer to `room:list`.
//! Only what the owner may see in the menu: the number of the room, its goal cut short, how many agents
//! are in and how many seats are free. Never a token, a code or a task text.

use serde_json::Value;

/// A room of the room has 8 agents at most.
pub const SEATS: usize = 8;
/// The menu shows this many rooms; the rest is one line "and more".
pub const SHOWN: usize = 8;
/// The goal is cut to this many characters.
pub const GOAL: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomLine {
    /// The number of the room; `None` for the line "and more".
    pub room: Option<u64>,
    pub label: String,
}

/// The lines of the open rooms of an answer to `room:list`; none for an answer that is not `ok`.
pub fn tray_lines(answer: &Value) -> Vec<RoomLine> {
    if answer["ok"] != true {
        return Vec::new();
    }
    let open: Vec<&Value> = answer["rooms"]
        .as_array()
        .map(|rooms| rooms.iter().filter(|r| r["closed"] != true).collect())
        .unwrap_or_default();
    let mut lines: Vec<RoomLine> = open
        .iter()
        .take(SHOWN)
        .filter_map(|room| line(room))
        .collect();
    if open.len() > SHOWN {
        lines.push(RoomLine {
            room: None,
            label: format!("и ещё комнат: {}", open.len() - SHOWN),
        });
    }
    lines
}

fn line(room: &Value) -> Option<RoomLine> {
    let number = room["room"].as_u64()?;
    let members = room["members"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let state = |m: &Value| m["state"].as_str().unwrap_or_default().to_owned();
    let joined = members.iter().filter(|m| state(m) == "joined").count();
    let taken = members.iter().filter(|m| state(m) != "revoked").count();
    let goal: String = room["goal"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let goal = goal.trim();
    let shown = if goal.chars().count() > GOAL {
        format!(
            "{}…",
            goal.chars().take(GOAL).collect::<String>().trim_end()
        )
    } else {
        goal.to_owned()
    };
    Some(RoomLine {
        room: Some(number),
        label: format!(
            "#{number} · {shown} · участников {joined}, свободно {}",
            SEATS.saturating_sub(taken)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn room(number: u64, goal: &str, states: &[&str]) -> Value {
        let members: Vec<Value> = states
            .iter()
            .enumerate()
            .map(|(i, s)| json!({ "name": format!("agent-{i}"), "token": format!("secret-token-{i}"), "role": "role", "state": s }))
            .collect();
        json!({ "room": number, "goal": goal, "closed": false, "members": members, "tasks": [], "handoffs": [] })
    }

    #[test]
    fn an_answer_that_is_not_ok_or_has_no_rooms_gives_no_lines() {
        assert!(tray_lines(&json!({ "ok": false, "error": "OFF" })).is_empty());
        assert!(tray_lines(&json!({ "ok": true, "rooms": [] })).is_empty());
        assert!(tray_lines(&json!({})).is_empty());
        assert!(tray_lines(&Value::Null).is_empty());
    }

    #[test]
    fn a_room_shows_its_number_its_goal_who_is_in_and_the_free_seats() {
        let answer = json!({ "ok": true, "rooms": [room(3, "Fix the login", &["joined", "joined", "invited"])] });
        let lines = tray_lines(&answer);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].room, Some(3));
        assert_eq!(
            lines[0].label,
            "#3 · Fix the login · участников 2, свободно 5"
        );
    }

    #[test]
    fn a_revoked_seat_is_free_again_and_a_closed_room_is_not_shown() {
        let mut closed = room(2, "Old", &["joined"]);
        closed["closed"] = json!(true);
        let answer = json!({ "ok": true, "rooms": [closed, room(4, "G", &["joined", "revoked", "revoked"])] });
        let lines = tray_lines(&answer);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].label, "#4 · G · участников 1, свободно 7");
    }

    #[test]
    fn a_full_room_has_no_free_seats_and_the_count_never_goes_below_zero() {
        let states = vec!["joined"; 9];
        let lines = tray_lines(&json!({ "ok": true, "rooms": [room(1, "G", &states)] }));
        assert!(
            lines[0].label.ends_with("участников 9, свободно 0"),
            "{}",
            lines[0].label
        );
    }

    #[test]
    fn a_long_goal_is_cut_by_characters_and_control_characters_become_spaces() {
        let goal = "Собрать\u{1b}[31mотчёт по всем тестам\nи выложить в релиз";
        let lines = tray_lines(&json!({ "ok": true, "rooms": [room(1, goal, &["joined"])] }));
        let label = &lines[0].label;
        assert!(label.contains('…'), "{label}");
        assert!(!label.chars().any(char::is_control), "{label}");
        let shown = label.split(" · ").nth(1).unwrap();
        assert_eq!(shown.chars().count(), GOAL + 1, "{shown}");
    }

    #[test]
    fn more_rooms_than_the_menu_holds_end_with_one_line_and_more() {
        let rooms: Vec<Value> = (1..=11).map(|n| room(n, "G", &["joined"])).collect();
        let lines = tray_lines(&json!({ "ok": true, "rooms": rooms }));
        assert_eq!(lines.len(), SHOWN + 1);
        assert_eq!(lines[SHOWN].room, None);
        assert_eq!(lines[SHOWN].label, "и ещё комнат: 3");
        assert_eq!(lines[0].room, Some(1));
    }

    #[test]
    fn no_token_and_no_task_text_reaches_a_line() {
        let mut r = room(1, "G", &["joined", "joined"]);
        r["tasks"] = json!([{ "id": 1, "to": "agent-0", "phase": "assigned" }]);
        let lines = tray_lines(&json!({ "ok": true, "rooms": [r] }));
        let all: String = lines.iter().map(|l| l.label.clone()).collect();
        assert!(!all.contains("secret") && !all.contains("agent-0"), "{all}");
    }
}

#[cfg(test)]
mod forwarded_frames {
    use crate::Manager;
    use serde_json::json;

    #[test]
    fn room_open_keeps_the_number_of_roles_and_the_language() {
        let frame = json!({
            "type": "room:open", "request_id": "r1", "goal": "build", "roles": 3, "lang": "ru",
            "secret": "must not pass"
        });
        let sent = Manager::history_frame(&frame).expect("room:open is forwarded");
        assert_eq!(sent["goal"], "build");
        assert_eq!(sent["roles"], 3, "the number of roles reaches the server");
        assert_eq!(sent["lang"], "ru");
        assert!(
            sent.get("secret").is_none(),
            "a field that is not known does not pass"
        );
    }

    #[test]
    fn room_open_keeps_the_role_names_and_the_shared_flag() {
        let frame = json!({
            "type": "room:open", "request_id": "r3", "goal": "build", "shared": true,
            "roles": ["Тестировщик", "Ревьюер", 5, "a", "b", "c", "d", "e", "f"]
        });
        let sent = Manager::history_frame(&frame).expect("room:open is forwarded");
        assert_eq!(sent["shared"], true, "the shared flag reaches the server");
        let names = sent["roles"]
            .as_array()
            .expect("the role names reach the server");
        assert_eq!(names[0], "Тестировщик");
        assert_eq!(names[1], "Ревьюер");
        assert!(names.iter().all(|n| n.is_string()), "only text is a name");
        assert!(names.len() <= 7, "at most seven names");
    }
    #[test]
    fn room_open_keeps_the_limit_of_seats() {
        let frame = json!({ "type": "room:open", "request_id": "r4", "goal": "g", "shared": true, "seats": 5 });
        let sent = Manager::history_frame(&frame).expect("room:open is forwarded");
        assert_eq!(sent["seats"], 5, "the limit of seats reaches the server");
        assert_eq!(sent["shared"], true);
    }

    #[test]
    fn room_open_keeps_the_check_commands_as_text_five_at_most() {
        let frame = json!({
            "type": "room:open", "request_id": "r5", "goal": "g", "shared": true,
            "checks": ["cargo test", 7, "npm run lint", "a", "b", "c", "d"]
        });
        let sent = Manager::history_frame(&frame).expect("room:open is forwarded");
        let checks = sent["checks"]
            .as_array()
            .expect("the commands reach the server");
        assert_eq!(checks[0], "cargo test");
        assert_eq!(checks[1], "npm run lint");
        assert!(
            checks.iter().all(|c| c.is_string()),
            "only text is a command"
        );
        assert!(checks.len() <= 5, "at most five commands");
    }

    #[test]
    fn a_wrong_limit_of_a_room_is_never_dropped_in_silence() {
        let frame = json!({
            "type": "room:limits", "request_id": "r", "room": 2, "calls": 5, "worker_steps": -1
        });
        assert_eq!(Manager::history_frame(&frame).expect("forwarded"), frame);
        let text = json!({ "type": "room:limits", "room": 2, "calls": "5" });
        assert!(Manager::history_frame(&text).is_none());
    }

    #[test]
    fn roles_must_be_a_number_and_unknown_commands_do_not_pass() {
        let text = json!({ "type": "room:open", "request_id": "r2", "goal": "g", "roles": "3" });
        assert!(
            Manager::history_frame(&text)
                .expect("forwarded")
                .get("roles")
                .is_none()
        );
        assert!(Manager::history_frame(&json!({ "type": "server:stop" })).is_none());
    }

    /// SPEC-022 task 12: the stop button of a worker, the grant and the providers reach the server.
    #[test]
    fn the_frames_of_workers_and_providers_pass_with_their_numbers_texts_and_lists() {
        let stop = json!({ "type": "room:worker_stop", "request_id": "a", "room": 3, "worker": 2 });
        assert_eq!(Manager::history_frame(&stop).expect("forwarded"), stop);
        let grant = json!({
            "type": "room:grant", "request_id": "b", "room": 3, "service": "s", "model": "m",
            "folder": "C:\\work", "access": "write", "commands": ["cargo test"], "browser": true, "steps": 9
        });
        assert_eq!(Manager::history_frame(&grant).expect("forwarded"), grant);
        let set = json!({
            "type": "provider:set", "request_id": "c", "id": "p", "base_url": "https://x.example/v1",
            "key": "k", "rpm": 2, "rph": 0,
            "models": ["plain", { "name": "deep", "kinds": ["review"], "tools": false }]
        });
        assert_eq!(Manager::history_frame(&set).expect("forwarded"), set);
        for kind in [
            "room:grant_decline",
            "room:grant_revoke",
            "provider:list",
            "provider:remove",
        ] {
            assert!(
                Manager::history_frame(&json!({ "type": kind })).is_some(),
                "{kind}"
            );
        }
        let limit = json!({ "type": "provider:limits", "request_id": "d", "answers_per_hour": 40 });
        assert_eq!(Manager::history_frame(&limit).expect("forwarded"), limit);
    }

    #[test]
    fn what_is_not_text_or_a_number_in_a_worker_frame_is_dropped_here() {
        let odd = json!({
            "type": "room:grant", "worker": "2", "service": 5, "commands": ["ok", 7], "browser": "yes",
            "models": [{ "kinds": ["quick"] }, 3]
        });
        let sent = Manager::history_frame(&odd).expect("forwarded");
        assert!(sent.get("worker").is_none() && sent.get("service").is_none());
        assert!(sent.get("browser").is_none());
        assert_eq!(sent["commands"], json!(["ok"]));
        assert_eq!(sent["models"], json!([]));
    }

    #[test]
    fn the_advisor_frames_pass_with_a_mode_and_a_flag() {
        let mode = json!({ "type": "room:advisor_mode", "request_id": "m", "mode": "confirm" });
        assert_eq!(Manager::history_frame(&mode).expect("forwarded"), mode);
        let grant = json!({ "type": "room:advisor", "request_id": "g", "room": 4, "grant": true });
        assert_eq!(Manager::history_frame(&grant).expect("forwarded"), grant);
        let odd = json!({ "type": "room:advisor", "room": 4, "grant": "yes" });
        assert!(Manager::history_frame(&odd).expect("forwarded").get("grant").is_none());
    }
}