//! SPEC-021-rooms-2, task 4 — AC3 (FR-5), AC4 (FR-6), AC8 (FR-11) and AC9 (FR-12):
//! - every `room_*` answer and refusal in every participant state (before joining, waiting,
//!   task assigned, task received, task reported, room closed) ends with a `next:` line naming the
//!   single next action for that caller without leaking another member's brief, report or code, and
//!   refusals `DENIED` and `INVITE_INVALID` never disclose whether a room exists;
//! - `room_wait` returns at once when an unseen event is already there, otherwise holds up to the
//!   keepalive window (`MCP_ROOMS_WAIT_MS` in debug builds, 45 s by default) and answers
//!   `keepalive` with pulses that grow, and `park_limit` (with `next:` to end the turn) only after the idle time
//!   on the clock (SPEC-021-rooms-3 FR-13); task assignment and delivered handoff wake a waiting caller within a
//!   second; token revocation and `room:close` wake a waiting caller at once with `DENIED` and
//!   `CLOSED`;
//! - with `SWARM=off` (and unset) `tools/list` keeps the 24 contract descriptors unchanged, while
//!   `SWARM=on` exposes `room_wait` alongside the five first-slice room tools.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_wait`.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::time::timeout;

const T0: u64 = 1_800_000_000_000;
const GOAL: &str = "Проверить ожидание и подсказки goal-31f4";
const GOAL_MARK: &str = "goal-31f4";
const BRIEF_B: &str = "Собрать отчёт исполнителя B brief-b812";
const BRIEF_B_MARK: &str = "brief-b812";
const BODY_B: &str = "Отчёт B готов: выдержка line-b44a\nПриватная часть B body-b903";
const BODY_B_MARK: &str = "body-b903";
const OFFER_B: &str = "выдержка line-b44a";
const BRIEF_C: &str = "Чужое задание C foreign-brief-c771";
const BRIEF_C_MARK: &str = "foreign-brief-c771";
const BODY_C: &str = "Чужой отчёт C foreign-body-c559";
const BODY_C_MARK: &str = "foreign-body-c559";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).expect("randomness");
    hex(&bytes)
}

fn sha256(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

fn shown(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut clean = serde_json::Map::new();
            for (k, v) in map {
                if matches!(k.as_str(), "code" | "phrase" | "secret") {
                    continue;
                }
                clean.insert(k.clone(), shown(v));
            }
            Value::Object(clean)
        }
        Value::Array(items) => Value::Array(items.iter().map(shown).collect()),
        other => other.clone(),
    }
}

/// Splits a `room_*` text response into `(json_or_head, next_line)` and verifies that the very
/// last line starts with `next:` and holds a non-empty instruction without any forbidden markers.
fn split_next<'a>(text: &'a str, label: &str, forbidden: &[(&str, &str)]) -> (&'a str, &'a str) {
    let (head, last) = text
        .rsplit_once('\n')
        .unwrap_or_else(|| panic!("{label}: answer has no trailing next: line"));
    assert!(
        last.starts_with("next:") && !last["next:".len()..].trim().is_empty(),
        "{label}: last line must start with non-empty 'next:': {last}"
    );
    for (what, secret) in forbidden {
        assert!(!last.contains(secret), "{label}: next: line leaked {what}");
    }
    (head, last)
}

fn parse_room_answer<'a>(
    text: &'a str,
    label: &str,
    forbidden: &[(&str, &str)],
) -> (Value, &'a str) {
    let (head, next) = split_next(text, label, forbidden);
    let parsed: Value =
        serde_json::from_str(head).unwrap_or_else(|_| panic!("{label}: head is not JSON"));
    (parsed, next)
}

#[derive(Clone)]
struct Agent {
    id: String,
    name: String,
    secret: String,
}

struct Profile {
    base: PathBuf,
    root: PathBuf,
    appdata: PathBuf,
    clock: PathBuf,
    key: String,
}

impl Profile {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let base = std::env::temp_dir().join(format!(
            "mcp-rooms-wait-{name}-{}-{nanos}",
            std::process::id()
        ));
        let root = base.join("root");
        let appdata = root.join("appdata");
        std::fs::create_dir_all(&appdata).expect("a temporary profile");
        std::fs::create_dir_all(base.join("config")).expect("a temporary profile");
        Self {
            clock: base.join("clock.txt"),
            base,
            root,
            appdata,
            key: random_hex(32),
        }
    }

    fn rooms(&self) -> PathBuf {
        self.appdata.join("MCP Terminal Data").join("rooms")
    }

    fn set_clock(&self, now_ms: u64) {
        let next = self.base.join("clock.next");
        std::fs::write(&next, now_ms.to_string()).expect("the clock file");
        std::fs::rename(&next, &self.clock).expect("the clock file");
    }

    fn kept(&self) -> Vec<(PathBuf, String)> {
        let mut kept = Vec::new();
        let mut folders = vec![self.rooms()];
        while let Some(folder) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                } else if let Ok(bytes) = std::fs::read(&path) {
                    kept.push((path, String::from_utf8_lossy(&bytes).into_owned()));
                }
            }
        }
        kept
    }

    fn audit_text(&self) -> String {
        std::fs::read_to_string(self.base.join("audit.log")).unwrap_or_default()
    }

    fn audited(&self, action: &str) -> bool {
        self.audit_text()
            .contains(&format!("\"action\":\"{action}\""))
    }

    fn assert_no_leaks(
        &self,
        secrets: &[(&str, String)],
        text_marks: &[(&str, &str)],
        stderr: &str,
    ) {
        for (path, content) in self.kept() {
            for (what, secret) in secrets {
                assert!(
                    !content.contains(secret.as_str()),
                    "{what} is on disk in {}",
                    path.display()
                );
            }
        }
        let audit = self.audit_text();
        assert!(!audit.trim().is_empty(), "audit log must not be empty");
        for (what, secret) in secrets {
            assert!(
                !audit.contains(secret.as_str()),
                "{what} leaked into audit.log"
            );
            assert!(
                !stderr.contains(secret.as_str()),
                "{what} leaked into stderr"
            );
        }
        for (what, mark) in text_marks {
            assert!(!audit.contains(mark), "{what} leaked into audit.log");
            assert!(!stderr.contains(mark), "{what} leaked into stderr");
        }
    }

    async fn launch(&self, now_ms: u64, settings: &[(&str, &str)], omit_swarm: bool) -> Server {
        self.set_clock(now_ms);
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("a free port")
            .port();
        let mut command = Command::new(env!("CARGO_BIN_EXE_mcp-terminal-server"));
        command.current_dir(&self.root).env_clear();
        for (key, value) in std::env::vars_os() {
            let name = key.to_string_lossy().to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "systemroot"
                    | "windir"
                    | "temp"
                    | "tmp"
                    | "path"
                    | "pathext"
                    | "comspec"
                    | "userprofile"
            ) {
                command.env(&key, &value);
            }
        }
        command
            .env("LOCALAPPDATA", &self.appdata)
            .env("FILES_ROOT", &self.root)
            .env("PORT", port.to_string())
            .env("MCP_CONTROL", "stdio")
            .env("TUNNEL_PROVIDER", "none")
            .env("DOTENV_PATH", self.base.join("config").join("missing.env"))
            .env("AUDIT_LOG_FILE", self.base.join("audit.log"))
            .env("MCP_API_KEY", &self.key)
            .env("ACCESS_TOKENS", "on")
            .env("MCP_ROOMS_NOW_FILE", &self.clock);
        if !omit_swarm {
            command.env("SWARM", "on");
        }
        command
            .envs(settings.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().expect("the server program starts");
        let (sender, frames) = mpsc::unbounded_channel();
        let stdout = child.stdout.take().expect("the output of the server");
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(frame) = line.strip_prefix("[CTL] ")
                    && let Ok(value) = serde_json::from_str::<Value>(frame)
                {
                    let _ = sender.send(value);
                }
            }
        });
        let errors = Arc::new(Mutex::new(String::new()));
        let sink = errors.clone();
        let stderr = child.stderr.take().expect("the errors of the server");
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut text = sink.lock().unwrap_or_else(|e| e.into_inner());
                if text.len() < 8192 {
                    text.push_str(&line);
                    text.push('\n');
                }
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("an HTTP client");
        let mut server = Server {
            stdin: child.stdin.take(),
            child,
            frames,
            errors,
            port,
            http,
            seq: 0,
        };
        server.answer("server:ready", None).await;
        server
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    frames: mpsc::UnboundedReceiver<Value>,
    errors: Arc<Mutex<String>>,
    port: u16,
    http: reqwest::Client,
    seq: u64,
}

impl Server {
    fn errors(&self) -> String {
        self.errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    async fn answer(&mut self, kind: &str, request: Option<&str>) -> Value {
        let frames = &mut self.frames;
        let waited = timeout(Duration::from_secs(60), async {
            while let Some(frame) = frames.recv().await {
                if frame["type"] == kind && request.is_none_or(|id| frame["request_id"] == id) {
                    return Some(frame);
                }
            }
            None
        })
        .await;
        match waited {
            Ok(Some(frame)) => frame,
            Ok(None) => panic!("the server ended before {kind}: {}", self.errors()),
            Err(_) => panic!("no {kind} within a minute: {}", self.errors()),
        }
    }

    async fn control(&mut self, mut frame: Value) -> Value {
        self.seq += 1;
        let id = format!("t{}", self.seq);
        frame["request_id"] = json!(id);
        let kind = if frame["type"]
            .as_str()
            .is_some_and(|kind| kind.starts_with("token:"))
        {
            "token:result"
        } else {
            "room:result"
        };
        let mut line = frame.to_string();
        line.push('\n');
        let stdin = self.stdin.as_mut().expect("the control pipe is open");
        stdin
            .write_all(line.as_bytes())
            .await
            .expect("the control pipe takes a command");
        stdin
            .flush()
            .await
            .expect("the control pipe takes a command");
        self.answer(kind, Some(&id)).await
    }

    async fn token(&mut self, name: &str) -> Agent {
        let made = self
            .control(json!({ "type": "token:create", "name": name, "scope": "full" }))
            .await;
        assert_eq!(made["ok"], true, "token:create: {}", shown(&made));
        Agent {
            id: made["token"]["id"].as_str().expect("a token id").to_owned(),
            name: name.to_owned(),
            secret: made["secret"].as_str().expect("a token secret").to_owned(),
        }
    }

    async fn open_phrases(&mut self, goal: &str, roles: usize) -> (u64, String, Vec<String>) {
        let opened = self
            .control(json!({ "type": "room:open", "goal": goal, "roles": roles }))
            .await;
        assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
        let room = opened["room"].as_u64().expect("room number");
        let coord = opened["code"].as_str().expect("coord code").to_owned();
        let workers = opened["roles"]
            .as_array()
            .expect("roles")
            .iter()
            .map(|r| r["code"].as_str().expect("role code").to_owned())
            .collect();
        (room, coord, workers)
    }

    async fn rpc_raw(&self, secret: &str, seq: u64, method: &str, params: Value) -> String {
        let body = json!({
            "jsonrpc": "2.0", "id": seq, "method": method, "params": params
        });
        let response = self
            .http
            .post(format!("http://127.0.0.1:{}/mcp", self.port))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .header("Authorization", format!("Bearer {secret}"))
            .body(body.to_string())
            .send()
            .await
            .unwrap_or_else(|e| panic!("{method}: no answer: {e}"));
        let status = response.status();
        let bytes = response.bytes().await.unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(status.is_success(), "{method}: HTTP {status}");
        text
    }

    async fn tools_list_raw(&mut self, secret: &str) -> String {
        self.seq += 1;
        let text = self
            .rpc_raw(secret, self.seq, "tools/list", json!({}))
            .await;
        let frame: Value = serde_json::from_str(&text).expect("tools/list JSON");
        assert!(frame.get("error").is_none(), "tools/list error");
        frame["result"]["tools"].to_string()
    }

    fn call_task(
        &self,
        agent: &Agent,
        seq: u64,
        tool: &'static str,
        arguments: Value,
    ) -> tokio::task::JoinHandle<Result<String, String>> {
        let http = self.http.clone();
        let port = self.port;
        let secret = agent.secret.clone();
        tokio::spawn(async move {
            let body = json!({
                "jsonrpc": "2.0", "id": seq, "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            });
            let response = http
                .post(format!("http://127.0.0.1:{port}/mcp"))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .header("MCP-Protocol-Version", "2025-11-25")
                .header("Authorization", format!("Bearer {secret}"))
                .body(body.to_string())
                .send()
                .await
                .unwrap_or_else(|e| panic!("{tool}: no answer: {e}"));
            let status = response.status();
            let bytes = response.bytes().await.unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if !status.is_success() {
                return Err(format!("HTTP {status}"));
            }
            decode_tool(tool, &text)
        })
    }

    async fn call(
        &mut self,
        agent: &Agent,
        tool: &'static str,
        arguments: Value,
    ) -> Result<String, String> {
        self.seq += 1;
        let text = self
            .rpc_raw(
                &agent.secret,
                self.seq,
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            )
            .await;
        decode_tool(tool, &text)
    }

    async fn stop(mut self) {
        drop(self.stdin.take());
        let ended = timeout(Duration::from_secs(20), self.child.wait()).await;
        assert!(
            ended.is_ok(),
            "the server did not stop when its control pipe closed"
        );
    }
}

fn decode_tool(tool: &str, text: &str) -> Result<String, String> {
    let frame: Value =
        serde_json::from_str(text).unwrap_or_else(|_| panic!("{tool}: response is not JSON"));
    assert!(frame.get("error").is_none(), "{tool}: JSON-RPC error");
    let result = &frame["result"];
    let said = result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if result["isError"] == true {
        Err(said)
    } else {
        Ok(said)
    }
}

/// AC3 (FR-5): every `room_*` response and refusal across all participant states — before joining,
/// waiting without tasks, task assigned (`room_ack` 3), task received (`room_report`), task
/// reported (`room_wait`), and room closed (`CLOSED`) — ends with `next:` naming the single next
/// step for that participant, with no foreign text or codes; `DENIED` and `INVITE_INVALID` are
/// identical for existing and non-existent rooms.
#[tokio::test]
async fn every_room_tool_ends_with_a_state_specific_next_line_without_leaking_foreign_data() {
    let profile = Profile::new("next");
    let mut s = profile
        .launch(T0, &[("MCP_ROOMS_WAIT_MS", "200")], false)
        .await;
    let coord = s.token("nx-coord").await;
    let b = s.token("nx-b").await;
    let c = s.token("nx-c").await;
    let outsider = s.token("nx-out").await;

    let (room, code_coord, role_codes) = s.open_phrases(GOAL, 2).await;
    let forbidden: Vec<(&str, &str)> = vec![
        ("goal", GOAL_MARK),
        ("B brief", BRIEF_B_MARK),
        ("B body", BODY_B_MARK),
        ("C brief", BRIEF_C_MARK),
        ("C body", BODY_C_MARK),
        ("coord code", code_coord.as_str()),
        ("role 0 code", role_codes[0].as_str()),
        ("role 1 code", role_codes[1].as_str()),
    ];

    // 1. Before joining: DENIED and INVITE_INVALID end with next: and do not reveal room existence.
    let pre_real = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect_err("unjoined member cannot read board");
    let pre_fake = s
        .call(&b, "room_board", json!({ "room": 9999 }))
        .await
        .expect_err("unknown room");
    let (pre_head, _) = split_next(&pre_real, "pre-join DENIED", &forbidden);
    assert!(pre_head.starts_with("DENIED"));
    assert_eq!(
        pre_real, pre_fake,
        "DENIED must not reveal whether the room exists"
    );

    let inv_bad = s
        .call(
            &b,
            "room_join",
            json!({ "code": "room_00000000000000000000000000000000" }),
        )
        .await
        .expect_err("unknown code");
    let inv_rejoin_real = s
        .call(&outsider, "room_join", json!({ "room": room }))
        .await
        .expect_err("outsider rejoin existing room");
    let inv_rejoin_fake = s
        .call(&outsider, "room_join", json!({ "room": 9999 }))
        .await
        .expect_err("outsider rejoin unknown room");
    let (inv_head, _) = split_next(&inv_bad, "INVITE_INVALID", &forbidden);
    assert!(inv_head.starts_with("INVITE_INVALID"));
    assert_eq!(inv_rejoin_real, inv_rejoin_fake);

    // 2. Joined and waiting for a task.
    let join_coord = s
        .call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("coord joins");
    let (_, coord_next) = parse_room_answer(&join_coord, "coord join", &forbidden);
    assert!(
        coord_next.contains("room_assign") || coord_next.contains("room_board"),
        "coordinator next: should guide coordination: {coord_next}"
    );

    let join_b = s
        .call(&b, "room_join", json!({ "code": role_codes[0] }))
        .await
        .expect("B joins");
    let (_, b_wait_next) = parse_room_answer(&join_b, "B join waiting", &forbidden);
    assert!(
        b_wait_next.contains("room_wait"),
        "idle worker next: must say to wait (room_wait): {b_wait_next}"
    );
    let board_b_idle = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("B idle board");
    let (_, board_idle_next) = parse_room_answer(&board_b_idle, "B idle board", &forbidden);
    assert!(
        board_idle_next.contains("room_wait"),
        "idle board next: must name room_wait: {board_idle_next}"
    );

    // Seat C with foreign task & foreign report to test strict isolation of B's next: lines.
    s.call(&c, "room_join", json!({ "code": role_codes[1] }))
        .await
        .expect("C joins");
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 4, "to": c.name, "brief": BRIEF_C }),
    )
    .await
    .expect("assign 4 to C");
    s.call(
        &c,
        "room_report",
        json!({ "room": room, "id": 4, "body": BODY_C }),
    )
    .await
    .expect("C reports 4");

    // 3. Task 3 assigned to B -> next: tells B to confirm task 3 (`room_ack`).
    let assigned_3 = s
        .call(
            &coord,
            "room_assign",
            json!({ "room": room, "id": 3, "to": b.name, "brief": BRIEF_B }),
        )
        .await
        .expect("assign 3 to B");
    let _ = parse_room_answer(&assigned_3, "coord room_assign", &forbidden);

    let board_b_assigned = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("B assigned board");
    let (_, assigned_next) = parse_room_answer(&board_b_assigned, "B assigned board", &forbidden);
    assert!(
        assigned_next.contains("room_ack") && assigned_next.contains('3'),
        "assigned next: must tell B to confirm task 3 (room_ack): {assigned_next}"
    );

    // After room_ack -> task 3 is received -> next: tells B to hand in report (`room_report`).
    let ack_b = s
        .call(&b, "room_ack", json!({ "room": room, "id": 3 }))
        .await
        .expect("B acks 3");
    let (_, ack_next) = parse_room_answer(&ack_b, "B room_ack", &forbidden);
    assert!(
        ack_next.contains("room_report") && ack_next.contains('3'),
        "received next: must tell B to submit report for task 3: {ack_next}"
    );

    // 4. After room_report -> task 3 is reported -> next: tells B to wait (`room_wait`).
    let rep_b = s
        .call(
            &b,
            "room_report",
            json!({ "room": room, "id": 3, "body": BODY_B, "offer": OFFER_B }),
        )
        .await
        .expect("B reports 3");
    let (_, rep_next) = parse_room_answer(&rep_b, "B room_report", &forbidden);
    assert!(
        rep_next.contains("room_wait"),
        "reported next: must tell B to wait (room_wait): {rep_next}"
    );

    // 5. Closed room -> CLOSED refusal ends with next: telling the member to stop.
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "room:close: {}", shown(&closed));

    for tool in ["room_board", "room_wait"] {
        let err = s
            .call(&b, tool, json!({ "room": room }))
            .await
            .expect_err("closed room tool call");
        let (head, closed_next) = split_next(&err, "closed room refusal", &forbidden);
        assert!(head.starts_with("CLOSED"), "{tool} head: {head}");
        assert!(
            !closed_next.contains("room_wait"),
            "closed room next: must tell the agent to stop, not call room_wait again: {closed_next}"
        );
    }

    let stderr = s.errors();
    s.stop().await;
    let secrets = vec![
        ("coord code", code_coord.clone()),
        ("coord hash", sha256(&code_coord)),
        ("role 0 code", role_codes[0].clone()),
        ("role 0 hash", sha256(&role_codes[0])),
        ("role 1 code", role_codes[1].clone()),
        ("role 1 hash", sha256(&role_codes[1])),
        ("coord secret", coord.secret),
        ("B secret", b.secret),
        ("C secret", c.secret),
        ("outsider secret", outsider.secret),
        ("MCP_API_KEY", profile.key.clone()),
    ];
    profile.assert_no_leaks(
        &secrets,
        &[
            ("goal", GOAL_MARK),
            ("B brief", BRIEF_B_MARK),
            ("B body", BODY_B_MARK),
            ("C brief", BRIEF_C_MARK),
            ("C body", BODY_C_MARK),
        ],
        &stderr,
    );
}

/// SPEC-021-rooms-3 AC12 (FR-13), instead of the five empty pulses of rooms-2 AC4: an empty `room_wait` holds one
/// pulse (`MCP_ROOMS_WAIT_MS=100` in debug); every empty pulse after it is longer (2x, 4x, then 16/3x, as 45, 90,
/// 180 and 240 s in release); a chat is told to end its turn (`park_limit`) only after the idle time on the
/// clock (`MCP_ROOMS_PARK_MS=1500` in debug, 30 minutes in release), not after a number of requests.
#[tokio::test]
async fn room_wait_grows_its_pulses_and_parks_only_after_the_idle_time() {
    let profile = Profile::new("keepalive");
    let mut s = profile
        .launch(
            T0,
            &[("MCP_ROOMS_WAIT_MS", "100"), ("MCP_ROOMS_PARK_MS", "1500")],
            false,
        )
        .await;
    let coord = s.token("ka-coord").await;
    let worker = s.token("ka-worker").await;

    let (room, code_coord, role_codes) = s.open_phrases(GOAL, 1).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("coord joins");
    s.call(&worker, "room_join", json!({ "code": role_codes[0] }))
        .await
        .expect("worker joins");

    // 100, 200, 400 and 533 ms: each pulse is at least as long as its place in the row asks, and the first is short.
    let wanted = [80u64, 180, 360, 480];
    for (index, least) in wanted.iter().enumerate() {
        let started = Instant::now();
        let ans = s
            .call(&worker, "room_wait", json!({ "room": room }))
            .await
            .expect("room_wait keepalive");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(*least),
            "empty room_wait #{} returned too early ({elapsed:?})",
            index + 1
        );
        if index == 0 {
            assert!(
                elapsed < Duration::from_millis(180),
                "the first empty pulse is the short one ({elapsed:?})"
            );
        }
        let (val, next) = parse_room_answer(&ans, "keepalive", &[]);
        assert_eq!(
            val["status"],
            "keepalive",
            "pulse #{} is far from the idle time, so it is keepalive: {val}",
            index + 1
        );
        assert!(
            next.contains("room_wait"),
            "keepalive #{} next: should continue waiting: {next}",
            index + 1
        );
    }

    // About 1.3 s have passed; the next pulse (533 ms) ends past the 1.5 s of idle time.
    let fifth = s
        .call(&worker, "room_wait", json!({ "room": room }))
        .await
        .expect("the pulse that passes the idle time");
    let (val5, next5) = parse_room_answer(&fifth, "park_limit", &[]);
    assert_eq!(
        val5["status"], "park_limit",
        "after the idle time the answer is park_limit: {val5}"
    );
    assert!(
        !next5.contains("вызови room_wait") && !next5.contains("call room_wait"),
        "park_limit next: must instruct ending the turn, not polling room_wait: {next5}"
    );
    assert!(
        profile.audited("ROOM_WAIT"),
        "audit.log must record ROOM_WAIT"
    );
    s.stop().await;
}
/// AC4 (FR-6): when an unseen event already exists (`since` behind, or new assignment),
/// `room_wait` returns immediately; while parked on a long window (15 s), task assignment,
/// delivered handoff, `room:revoke` (`DENIED`) and `room:close` (`CLOSED`) each wake the waiting
/// caller in well under 1 second.
#[tokio::test]
async fn room_wait_wakes_at_once_on_assignment_handoff_revocation_and_close() {
    let profile = Profile::new("wake");
    let mut s = profile
        .launch(T0, &[("MCP_ROOMS_WAIT_MS", "15000")], false)
        .await;
    let coord = s.token("wk-coord").await;
    let b = s.token("wk-b").await;
    let c = s.token("wk-c").await;

    let (room, code_coord, role_codes) = s.open_phrases(GOAL, 2).await;
    s.call(&coord, "room_join", json!({ "code": code_coord }))
        .await
        .expect("coord joins");
    s.call(&b, "room_join", json!({ "code": role_codes[0] }))
        .await
        .expect("B joins");
    s.call(&c, "room_join", json!({ "code": role_codes[1] }))
        .await
        .expect("C joins");

    // 1. Assignment wakes parked B in < 1 s.
    let wait_b = s.call_task(&b, 8001, "room_wait", json!({ "room": room }));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let started = Instant::now();
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": b.name, "brief": BRIEF_B }),
    )
    .await
    .expect("coord assigns task 1 to B");
    let woken = wait_b
        .await
        .expect("wait task joins")
        .expect("room_wait wakes on assign");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "assignment must wake room_wait in under 1 s: {:?}",
        started.elapsed()
    );
    let (woken_json, woken_next) = parse_room_answer(&woken, "woken assign", &[]);
    assert_eq!(woken_json["status"], "event");
    let seq1 = woken_json["seq"].as_u64().expect("event seq");
    assert!(seq1 >= 1);
    assert!(woken_next.contains("room_ack"));

    // Calling room_wait with `since: 0` when seq1 >= 1 returns immediately without waiting 15 s.
    let instant_start = Instant::now();
    let replay_wait = s
        .call(&b, "room_wait", json!({ "room": room, "since": 0 }))
        .await
        .expect("immediate room_wait with older since");
    assert!(
        instant_start.elapsed() < Duration::from_millis(500),
        "unseen event via since=0 must answer at once"
    );
    let (replay_json, _) = parse_room_answer(&replay_wait, "since=0 wait", &[]);
    assert_eq!(replay_json["status"], "event");

    // 2. Delivered handoff wakes parked C in < 1 s.
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 1, "body": BODY_B, "offer": OFFER_B }),
    )
    .await
    .expect("B submits report with offer");
    let wait_c = s.call_task(&c, 8002, "room_wait", json!({ "room": room }));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let handoff_start = Instant::now();
    let handed = s
        .control(json!({
            "type": "room:handoff",
            "room": room,
            "source": 1,
            "next": 2,
            "to": c.id,
            "brief": "Продолжи по выдержке",
            "excerpt": OFFER_B,
            "review": true,
        }))
        .await;
    assert_eq!(handed["ok"], true, "room:handoff: {}", shown(&handed));
    let woken_c = wait_c
        .await
        .expect("wait C joins")
        .expect("C wakes on handoff");
    assert!(
        handoff_start.elapsed() < Duration::from_secs(1),
        "handoff must wake room_wait in under 1 s"
    );
    let (c_json, _) = parse_room_answer(&woken_c, "woken handoff", &[]);
    assert_eq!(c_json["status"], "event");

    // 3. Token revocation (`token:revoke` / `room:revoke`) wakes parked C at once with DENIED.
    let wait_revoke = s.call_task(&c, 8003, "room_wait", json!({ "room": room }));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let rev_start = Instant::now();
    let revoked = s
        .control(json!({ "type": "token:revoke", "id": c.id }))
        .await;
    assert_eq!(revoked["ok"], true, "token:revoke: {}", shown(&revoked));
    let rev_out = wait_revoke
        .await
        .expect("wait revoke joins")
        .expect_err("revoked waiter must receive DENIED");
    assert!(
        rev_start.elapsed() < Duration::from_secs(1),
        "token:revoke must wake room_wait in under 1 s"
    );
    let (rev_head, _) = split_next(&rev_out, "revoked wait", &[]);
    assert!(rev_head.starts_with("DENIED"), "revoked head: {rev_head}");

    // 4. `room:close` wakes parked B at once with CLOSED.
    let wait_close = s.call_task(&b, 8004, "room_wait", json!({ "room": room }));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let close_start = Instant::now();
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "room:close: {}", shown(&closed));
    let close_out = wait_close
        .await
        .expect("wait close joins")
        .expect_err("closed waiter must receive CLOSED");
    assert!(
        close_start.elapsed() < Duration::from_secs(1),
        "room:close must wake room_wait in under 1 s"
    );
    let (close_head, _) = split_next(&close_out, "closed wait", &[]);
    assert!(
        close_head.starts_with("CLOSED"),
        "closed head: {close_head}"
    );

    s.stop().await;
}

/// AC9 (FR-12): with `SWARM=off` and with `SWARM` omitted, `tools/list` matches byte-for-byte with
/// the 24 contract descriptors (no `room_*` tools); with `SWARM=on`, `room_wait` joins the five
/// first-slice room tools (30 tools total).
#[tokio::test]
async fn swarm_on_adds_room_wait_while_swarm_off_keeps_the_24_tools_unchanged() {
    let profile = Profile::new("catalog");
    let mut unset = profile.launch(T0, &[], true).await;
    let key = profile.key.clone();
    let raw_unset = unset.tools_list_raw(&key).await;
    unset.stop().await;

    let mut off = profile.launch(T0, &[("SWARM", "off")], false).await;
    let raw_off = off.tools_list_raw(&key).await;
    off.stop().await;

    assert_eq!(
        raw_off, raw_unset,
        "SWARM=off and omitted SWARM must produce identical tools/list bytes"
    );
    let tools_off: Vec<Value> = serde_json::from_str(&raw_off).expect("off tools array");
    assert_eq!(tools_off.len(), 24, "SWARM=off must keep 24 tools");
    let contract: Vec<Value> = serde_json::from_str(include_str!("../../../contracts/tools.json"))
        .expect("contracts/tools.json");
    let off_names: Vec<&str> = tools_off
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    let mut sorted_off = off_names.clone();
    sorted_off.sort_unstable();
    let mut contract_names: Vec<&str> =
        contract.iter().filter_map(|t| t["name"].as_str()).collect();
    contract_names.sort_unstable();
    assert_eq!(sorted_off, contract_names, "exact 24 contract tool names");

    let mut on = profile.launch(T0, &[], false).await;
    let raw_on = on.tools_list_raw(&key).await;
    on.stop().await;
    let tools_on: Vec<Value> = serde_json::from_str(&raw_on).expect("on tools array");
    let on_names: Vec<&str> = tools_on.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(&on_names[..24], &off_names[..]);
    assert_eq!(
        &on_names[24..],
        &[
            "room_join",
            "room_board",
            "room_assign",
            "room_ack",
            "room_report",
            "room_say",
            "room_plan",
            "room_wait",
        ],
        "SWARM=on must expose room_wait, room_say and room_plan alongside the 5 room tools"
    );
}
