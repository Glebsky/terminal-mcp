//! SPEC-021-rooms-2, AC2 (FR-3, FR-4): the state of the rooms lives on disk and survives a restart
//! of the server, the codes of invitations do not, and a closed, erased or abandoned room leaves the
//! disk without touching its neighbours. A real server process on a throwaway profile: its own root,
//! which is also its working folder, `LOCALAPPDATA` inside that root (so that only the protection of
//! the server's own folder, not the sandbox of the root, keeps the state from the file tools), its
//! own audit file and port, a missing environment file in a folder of its own outside the root (the
//! server reserves the whole folder of `DOTENV_PATH`) and a clock file outside the root that moves
//! the debug clock of the rooms while the server runs (`MCP_ROOMS_NOW_FILE`). The owner speaks on
//! the control pipe, the agents over `/mcp` with their named tokens.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_persist`.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::time::timeout;

/// The debug clock of the rooms starts at a fixed moment, so that no invitation ends by itself.
const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;
const WEEK: u64 = 7 * DAY;
/// The texts of the tests, each with a marker in plain ASCII, whatever a file does with the rest.
const GOAL: &str = "Проверить инструкцию goal-5d1c";
const GOAL_MARK: &str = "goal-5d1c";
const NEIGHBOUR: &str = "Соседняя комната neighbour-7e21";
const NEIGHBOUR_MARK: &str = "neighbour-7e21";
const THIRD: &str = "Третья комната third-c4a9";
const BRIEF: &str = "Проверь шаг 3 brief-2b9e";
const BRIEF_MARK: &str = "brief-2b9e";
const BODY: &str = "В шаге 3 нет ссылки body-81c0";
const BODY_MARK: &str = "body-81c0";
/// What `file_read` answers for a path that belongs to the server (`files/error.rs`).
const PROTECTED: &str = "is protected server configuration";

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

fn goals(rooms: &Value) -> Vec<String> {
    rooms
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|room| room["goal"].as_str().map(str::to_owned))
        .collect()
}

/// An answer of the control pipe fit for a failure message: a one-time code is never printed.
fn shown(answer: &Value) -> Value {
    let mut answer = answer.clone();
    if let Some(fields) = answer.as_object_mut() {
        fields.remove("code");
    }
    answer
}

/// A named token with the full right, as the owner's shell makes it.
struct Agent {
    id: String,
    name: String,
    secret: String,
}

/// One throwaway profile; every server of a test starts on the same one.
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
        let base =
            std::env::temp_dir().join(format!("mcp-rooms-{name}-{}-{nanos}", std::process::id()));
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

    /// Where the server keeps the rooms, beside its tokens and its history (FR-3).
    fn rooms(&self) -> PathBuf {
        self.appdata.join("MCP Terminal Data").join("rooms")
    }

    /// Moves the debug clock of the rooms, also of a server that runs.
    fn set_clock(&self, now_ms: u64) {
        let next = self.base.join("clock.next");
        std::fs::write(&next, now_ms.to_string()).expect("the clock file");
        std::fs::rename(&next, &self.clock).expect("the clock file");
    }

    /// Every file under the folder of the rooms, with its text.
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

    /// The files under the folder of the rooms that hold `mark`.
    fn holding(&self, mark: &str) -> Vec<PathBuf> {
        self.kept()
            .into_iter()
            .filter(|(_, text)| text.contains(mark))
            .map(|(path, _)| path)
            .collect()
    }

    /// Nothing under the folder of the rooms holds any of `secrets`.
    fn assert_secret_free(&self, secrets: &[(&str, String)], when: &str) {
        for (path, text) in self.kept() {
            for (what, secret) in secrets {
                assert!(
                    !text.contains(secret.as_str()),
                    "{what} is on disk {when}: {}",
                    path.display()
                );
            }
        }
    }

    /// Whether the audit file has a record of `action`.
    fn audited(&self, action: &str) -> bool {
        std::fs::read_to_string(self.base.join("audit.log"))
            .is_ok_and(|log| log.contains(&format!("\"action\":\"{action}\"")))
    }

    /// A server on this profile, with the clock of the rooms at `now_ms`, once it is ready.
    async fn start(&self, now_ms: u64) -> Server {
        self.launch(now_ms, &[]).await
    }

    /// The same, with `settings` added to the environment of the server.
    async fn launch(&self, now_ms: u64, settings: &[(&str, &str)]) -> Server {
        self.set_clock(now_ms);
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("a free port")
            .port();
        let mut command = Command::new(env!("CARGO_BIN_EXE_mcp-terminal-server"));
        command.current_dir(&self.root).env_clear();
        // Only what Windows itself needs: nothing of the owner's settings reaches the test server.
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
            .env("SWARM", "on")
            .env("MCP_ROOMS_NOW_FILE", &self.clock)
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

    /// The next control frame of `kind`, with `request` as its `request_id` when one is named.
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

    /// One command of the owner's shell on the control pipe, and its answer.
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
        assert_eq!(made["ok"], true, "token:create: {made}");
        Agent {
            id: made["token"]["id"].as_str().expect("a token id").to_owned(),
            name: name.to_owned(),
            secret: made["secret"].as_str().expect("a token secret").to_owned(),
        }
    }

    /// A room with `goal` and `coordinator`: its number and the coordinator's code.
    async fn open(&mut self, coordinator: &Agent, goal: &str) -> (u64, String) {
        let opened = self
            .control(json!({ "type": "room:open", "coordinator": coordinator.id, "goal": goal }))
            .await;
        assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
        (
            opened["room"].as_u64().expect("a room number"),
            opened["code"]
                .as_str()
                .expect("the coordinator's code")
                .to_owned(),
        )
    }

    async fn invite(&mut self, room: u64, member: &Agent, role: &str) -> String {
        let invited = self
            .control(
                json!({ "type": "room:invite", "room": room, "token": member.id, "role": role }),
            )
            .await;
        assert_eq!(invited["ok"], true, "room:invite: {}", shown(&invited));
        invited["code"]
            .as_str()
            .expect("an invitation code")
            .to_owned()
    }

    async fn list(&mut self) -> Value {
        let listed = self.control(json!({ "type": "room:list" })).await;
        assert_eq!(listed["ok"], true, "room:list: {listed}");
        listed["rooms"].clone()
    }

    /// One tool call of `agent` over `/mcp`: the text of the answer, or of the refusal.
    async fn call(
        &mut self,
        agent: &Agent,
        tool: &str,
        arguments: Value,
    ) -> Result<String, String> {
        self.seq += 1;
        let body = json!({
            "jsonrpc": "2.0", "id": self.seq, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        });
        let response = self
            .http
            .post(format!("http://127.0.0.1:{}/mcp", self.port))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .header("Authorization", format!("Bearer {}", agent.secret))
            .body(body.to_string())
            .send()
            .await
            .unwrap_or_else(|e| panic!("{tool}: no answer: {e}"));
        let status = response.status();
        let bytes = response.bytes().await.unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(status.is_success(), "{tool}: HTTP {status}: {text}");
        let frame: Value =
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("{tool}: not JSON: {text}"));
        assert!(frame.get("error").is_none(), "{tool}: {frame}");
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

    /// The owner's shell goes away: the control pipe closes and the server stops by itself.
    async fn stop(mut self) {
        drop(self.stdin.take());
        let ended = timeout(Duration::from_secs(20), self.child.wait()).await;
        assert!(
            ended.is_ok(),
            "the server did not stop when its control pipe closed"
        );
    }

    /// A crash: the process is killed and writes nothing more.
    async fn kill(mut self) {
        self.child.kill().await.expect("the server is killed");
    }
}

/// AC2, FR-3: what was answered is on disk, survives a crash of the server and comes back as it was;
/// the codes of invitations do not; the file tools see the root but never the state; a closed room
/// leaves the disk, its neighbour stays, and the next room after a restart takes the next number.
#[tokio::test]
async fn a_room_with_a_task_and_a_report_survives_a_restart() {
    let profile = Profile::new("persist");
    // An ordinary file of the root with the same marker: the file tools do see the root.
    let control = profile.root.join("control-goal.txt");
    std::fs::write(&control, GOAL).expect("the control file");
    let mut s = profile.start(T0).await;
    let a = s.token("persist-a").await;
    let b = s.token("persist-b").await;
    let c = s.token("persist-c").await;
    let (room, code_a) = s.open(&a, GOAL).await;
    let code_b = s.invite(room, &b, "QA").await;
    let code_c = s.invite(room, &c, "Docs").await;
    let (neighbour, code_n) = s.open(&c, NEIGHBOUR).await;
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("the coordinator joins");
    s.call(&b, "room_join", json!({ "code": code_b }))
        .await
        .expect("B joins");
    s.call(
        &a,
        "room_assign",
        json!({ "room": room, "id": 1, "to": b.name, "brief": BRIEF }),
    )
    .await
    .expect("the coordinator gives B a task");
    s.call(&b, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("B takes the task");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 1, "body": BODY }),
    )
    .await
    .expect("B hands in the report");
    let report = s
        .control(json!({ "type": "room:report", "room": room, "id": 1 }))
        .await;
    assert_eq!(report["body"], BODY, "room:report: {report}");
    let rooms = s.list().await;
    assert_eq!(goals(&rooms), [GOAL, NEIGHBOUR], "room:list: {rooms}");
    let board_a = s
        .call(&a, "room_board", json!({ "room": room }))
        .await
        .expect("the coordinator's board");
    let board_b = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("B's board");
    assert!(board_b.contains(BRIEF_MARK), "B's board: {board_b}");
    let secrets = [
        ("the coordinator's code", code_a.clone()),
        ("B's code", code_b.clone()),
        ("C's code", code_c.clone()),
        ("the neighbour's code", code_n.clone()),
        ("the hash of the coordinator's code", sha256(&code_a)),
        ("the hash of B's code", sha256(&code_b)),
        ("the hash of C's code", sha256(&code_c)),
        ("the hash of the neighbour's code", sha256(&code_n)),
        ("A's secret", a.secret.clone()),
        ("B's secret", b.secret.clone()),
        ("C's secret", c.secret.clone()),
        ("MCP_API_KEY", profile.key.clone()),
    ];
    profile.assert_secret_free(&secrets, "while the codes are live");
    s.kill().await;

    let mut s = profile.start(T0).await;
    assert_eq!(
        s.list().await,
        rooms,
        "room:list is not what it was before the restart"
    );
    assert_eq!(
        s.call(&a, "room_board", json!({ "room": room })).await,
        Ok(board_a),
        "the coordinator's board after the restart"
    );
    assert_eq!(
        s.call(&b, "room_board", json!({ "room": room })).await,
        Ok(board_b),
        "B's board after the restart"
    );
    let report = s
        .control(json!({ "type": "room:report", "room": room, "id": 1 }))
        .await;
    assert_eq!(
        report["body"], BODY,
        "room:report after the restart: {report}"
    );
    let late = s.call(&c, "room_join", json!({ "code": code_c })).await;
    assert!(
        late.as_ref()
            .is_err_and(|text| text.starts_with("INVITE_INVALID")),
        "a code made before the restart: {late:?}"
    );
    let room_files = profile.holding(GOAL_MARK);
    assert!(
        !room_files.is_empty(),
        "the room is not on disk in {}",
        profile.rooms().display()
    );
    assert!(
        !profile.holding(BODY_MARK).is_empty(),
        "the report is not on disk"
    );
    profile.assert_secret_free(&secrets, "after the restart");

    // The file tools see an ordinary file of the root, never the state of the rooms.
    let read = s.call(&a, "file_read", json!({ "path": control })).await;
    assert!(
        read.as_ref().is_ok_and(|text| text.contains(GOAL_MARK)),
        "file_read of an ordinary file of the root: {read:?}"
    );
    for file in &room_files {
        let read = s.call(&a, "file_read", json!({ "path": file })).await;
        assert!(
            read.as_ref().is_err_and(|text| text.contains(PROTECTED)),
            "file_read of the state of the rooms {}: {read:?}",
            file.display()
        );
    }
    let found = s
        .call(
            &a,
            "file_search",
            json!({ "path": profile.root, "query": GOAL_MARK }),
        )
        .await
        .expect("file_search answers");
    let found: Value = serde_json::from_str(&found).expect("file_search answers JSON");
    let paths: Vec<String> = found["results"]
        .as_array()
        .expect("file_search answers its results")
        .iter()
        .map(|hit| {
            hit["path"]
                .as_str()
                .unwrap_or_default()
                .replace('/', "\\")
                .to_lowercase()
        })
        .collect();
    assert!(
        paths.iter().any(|path| path.ends_with("control-goal.txt")),
        "file_search does not find the ordinary file: {paths:?}"
    );
    assert!(
        !paths
            .iter()
            .any(|path| path.contains(r"mcp terminal data\rooms")),
        "file_search found the state of the rooms: {paths:?}"
    );

    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "room:close: {}", shown(&closed));
    for file in &room_files {
        assert!(
            !file.exists(),
            "the file of a closed room is still there: {}",
            file.display()
        );
    }
    assert!(
        profile.holding(GOAL_MARK).is_empty(),
        "a closed room is still on disk"
    );
    assert!(
        !profile.holding(NEIGHBOUR_MARK).is_empty(),
        "closing a room took its neighbour off the disk"
    );
    s.stop().await;

    let mut s = profile.start(T0).await;
    let rooms = s.list().await;
    assert_eq!(
        goals(&rooms),
        [NEIGHBOUR],
        "after a restart the closed room came back or its neighbour left"
    );
    assert_eq!(
        rooms[0]["room"], neighbour,
        "the neighbour changed its number"
    );
    let (next, _) = s.open(&a, THIRD).await;
    assert_eq!(
        next,
        neighbour + 1,
        "the next room after a restart does not take the next number"
    );
    s.stop().await;
}

/// FR-4: a room nobody touched for seven days is erased from memory and from disk when the server
/// starts, and the audit tells it; a minute before that it is still there.
#[tokio::test]
async fn a_room_without_events_for_seven_days_is_erased() {
    let profile = Profile::new("expire");
    let mut s = profile.start(T0).await;
    let a = s.token("expire-a").await;
    s.open(&a, GOAL).await;
    let room_files = profile.holding(GOAL_MARK);
    s.stop().await;

    let mut s = profile.start(T0 + WEEK - MINUTE).await;
    assert_eq!(
        goals(&s.list().await),
        [GOAL],
        "the room is gone before its seven days"
    );
    s.stop().await;
    assert!(
        !room_files.is_empty(),
        "the room was not on disk in {}",
        profile.rooms().display()
    );

    let mut s = profile.start(T0 + WEEK + MINUTE).await;
    assert!(
        goals(&s.list().await).is_empty(),
        "the room outlived seven days without events"
    );
    s.stop().await;
    for file in &room_files {
        assert!(
            !file.exists(),
            "the file of an expired room is still there: {}",
            file.display()
        );
    }
    assert!(
        profile.holding(GOAL_MARK).is_empty(),
        "the expired room is still on disk"
    );
    assert!(
        profile.audited("ROOM_EXPIRED"),
        "the audit does not tell ROOM_EXPIRED"
    );
}

/// FR-4, "erased by itself": a server that runs and gets no request at all erases a room left for
/// seven days (its sweep runs every 200 ms here), while a neighbour with a later event stays.
#[tokio::test]
async fn an_idle_server_erases_an_abandoned_room_by_itself() {
    let profile = Profile::new("idle");
    let mut s = profile.launch(T0, &[("MCP_ROOMS_SWEEP_MS", "200")]).await;
    let a = s.token("idle-a").await;
    let b = s.token("idle-b").await;
    s.open(&a, GOAL).await;
    let (neighbour, _) = s.open(&b, NEIGHBOUR).await;
    let room_files = profile.holding(GOAL_MARK);
    assert!(
        !room_files.is_empty(),
        "the room was not on disk in {}",
        profile.rooms().display()
    );
    profile.set_clock(T0 + 6 * DAY);
    // An event in the neighbour on the sixth day.
    s.invite(neighbour, &a, "QA").await;
    profile.set_clock(T0 + WEEK + MINUTE);
    // No request at all until the file is gone.
    let gone = timeout(Duration::from_secs(10), async {
        while room_files.iter().any(|file| file.exists()) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        gone.is_ok(),
        "an idle server did not erase a room left for seven days"
    );
    assert!(
        !profile.holding(NEIGHBOUR_MARK).is_empty(),
        "the neighbour left the disk"
    );
    assert!(
        profile.audited("ROOM_EXPIRED"),
        "the audit does not tell ROOM_EXPIRED"
    );
    assert_eq!(goals(&s.list().await), [NEIGHBOUR], "the rooms in memory");
    s.stop().await;
}

/// FR-4 at the moment of a call: with the sweep of the server far away, the first request after
/// seven days already finds the abandoned room gone, while a neighbour with a later event stays,
/// on disk too, and still works.
#[tokio::test]
async fn a_call_after_seven_days_finds_the_abandoned_room_gone() {
    let profile = Profile::new("live");
    let mut s = profile
        .launch(T0, &[("MCP_ROOMS_SWEEP_MS", "3600000")])
        .await;
    let a = s.token("live-a").await;
    let b = s.token("live-b").await;
    s.open(&a, GOAL).await;
    let (neighbour, _) = s.open(&b, NEIGHBOUR).await;
    let room_files = profile.holding(GOAL_MARK);
    profile.set_clock(T0 + 6 * DAY);
    // An event in the neighbour on the sixth day.
    s.invite(neighbour, &a, "QA").await;
    profile.set_clock(T0 + WEEK + MINUTE);
    let rooms = s.list().await;
    assert_eq!(
        goals(&rooms),
        [NEIGHBOUR],
        "a running server kept a room left for seven days, or dropped its neighbour"
    );
    assert!(
        !room_files.is_empty(),
        "the room was not on disk in {}",
        profile.rooms().display()
    );
    for file in &room_files {
        assert!(
            !file.exists(),
            "the file of an expired room is still there: {}",
            file.display()
        );
    }
    assert!(
        !profile.holding(NEIGHBOUR_MARK).is_empty(),
        "the neighbour left the disk"
    );
    assert!(
        profile.audited("ROOM_EXPIRED"),
        "the audit does not tell ROOM_EXPIRED"
    );
    let c = s.token("live-c").await;
    let invited = s.invite(neighbour, &c, "Docs").await;
    assert!(!invited.is_empty(), "the neighbour does not work any more");
    s.stop().await;
}

/// FR-3, FR-4: when the file of a room cannot be erased, `room:close` does not answer success and
/// the room stays as it is on disk; once the file can go, the room closes.
#[cfg(windows)]
#[tokio::test]
async fn a_room_whose_file_cannot_be_erased_is_not_closed() {
    use std::os::windows::fs::OpenOptionsExt;
    let profile = Profile::new("stuck");
    let mut s = profile.start(T0).await;
    let a = s.token("stuck-a").await;
    let (room, _) = s.open(&a, GOAL).await;
    let room_files = profile.holding(GOAL_MARK);
    assert!(
        !room_files.is_empty(),
        "the room was not on disk in {}",
        profile.rooms().display()
    );
    // Held open without leave to delete (FILE_SHARE_READ only): the server cannot erase them.
    let held: Vec<std::fs::File> = room_files
        .iter()
        .map(|file| {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(file)
                .expect("the file of the room opens")
        })
        .collect();
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_ne!(
        closed["ok"],
        true,
        "room:close answered success while the file of the room stays: {}",
        shown(&closed)
    );
    assert!(
        closed.to_string().contains("UNSAVED"),
        "room:close does not say UNSAVED: {}",
        shown(&closed)
    );
    let rooms = s.list().await;
    assert_eq!(
        goals(&rooms),
        [GOAL],
        "the room left memory while its file stays"
    );
    assert_eq!(
        rooms[0]["closed"], false,
        "memory and disk tell different rooms"
    );
    assert!(
        profile.audited("ROOM_SAVE_FAILED"),
        "the audit does not tell ROOM_SAVE_FAILED"
    );
    drop(held);
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(
        closed["ok"],
        true,
        "room:close once the file can go: {}",
        shown(&closed)
    );
    assert!(
        room_files.iter().all(|file| !file.exists()),
        "the file of a closed room is still there"
    );
    s.stop().await;
}

/// FR-4: the owner erases a room before closing it: it leaves memory and disk at once, its
/// neighbour stays, and after a restart neither it nor its number comes back.
#[tokio::test]
async fn the_owner_erases_an_open_room_at_once() {
    let profile = Profile::new("erase");
    let mut s = profile.start(T0).await;
    let a = s.token("erase-a").await;
    let (neighbour, _) = s.open(&a, NEIGHBOUR).await;
    // The room with the latest number: its number must not be given again.
    let (room, _) = s.open(&a, GOAL).await;
    let room_files = profile.holding(GOAL_MARK);
    let erased = s
        .control(json!({ "type": "room:erase", "room": room }))
        .await;
    assert_eq!(erased["ok"], true, "room:erase: {}", shown(&erased));
    assert_eq!(
        goals(&s.list().await),
        [NEIGHBOUR],
        "an erased room is still listed, or its neighbour is not"
    );
    assert!(
        !room_files.is_empty(),
        "the room was not on disk in {}",
        profile.rooms().display()
    );
    for file in &room_files {
        assert!(
            !file.exists(),
            "the file of an erased room is still there: {}",
            file.display()
        );
    }
    assert!(
        profile.holding(GOAL_MARK).is_empty(),
        "an erased room is still on disk"
    );
    assert!(
        !profile.holding(NEIGHBOUR_MARK).is_empty(),
        "erasing a room took its neighbour off the disk"
    );
    s.stop().await;

    let mut s = profile.start(T0).await;
    let rooms = s.list().await;
    assert_eq!(
        goals(&rooms),
        [NEIGHBOUR],
        "after a restart the erased room came back or its neighbour left"
    );
    assert_eq!(
        rooms[0]["room"], neighbour,
        "the neighbour changed its number"
    );
    let (next, _) = s.open(&a, THIRD).await;
    assert_eq!(
        next,
        room + 1,
        "the number of an erased room was given again"
    );
    s.stop().await;
}

/// FR-3: when the state cannot be written, the answer says UNSAVED, the room goes on in memory and
/// the audit tells ROOM_SAVE_FAILED.
#[tokio::test]
async fn a_room_that_cannot_be_saved_says_unsaved_and_goes_on_in_memory() {
    let profile = Profile::new("unsaved");
    let folder = profile.rooms();
    std::fs::create_dir_all(folder.parent().expect("the data folder of the server"))
        .expect("the data folder of the server");
    // A file where the folder of the rooms should be: nothing can be written there.
    std::fs::write(&folder, "not a folder").expect("the blocking file");
    let mut s = profile.start(T0).await;
    let a = s.token("unsaved-a").await;
    let opened = s
        .control(json!({ "type": "room:open", "coordinator": a.id, "goal": GOAL }))
        .await;
    assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
    assert!(
        opened.to_string().contains("UNSAVED"),
        "room:open does not say UNSAVED: {}",
        shown(&opened)
    );
    let code = opened["code"]
        .as_str()
        .expect("the coordinator's code")
        .to_owned();
    let joined = s
        .call(&a, "room_join", json!({ "code": code }))
        .await
        .expect("the room works in memory");
    assert!(
        joined.contains("UNSAVED"),
        "room_join does not say UNSAVED: {joined}"
    );
    assert_eq!(goals(&s.list().await), [GOAL], "the room is not in memory");
    s.stop().await;
    assert!(
        profile.audited("ROOM_SAVE_FAILED"),
        "the audit does not tell ROOM_SAVE_FAILED"
    );
}

/// AC24 (FR-27): the result, the reason and the feed stay after a restart.
#[tokio::test]
async fn the_result_the_reason_and_the_feed_survive_a_restart() {
    let profile = Profile::new("persist-result");
    let mut s = profile.start(T0).await;
    let a = s.token("res-a").await;
    let b = s.token("res-b").await;
    let (room, code_a) = s.open(&a, GOAL).await;
    let code_b = s.invite(room, &b, "QA").await;
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("the coordinator joins");
    s.call(&b, "room_join", json!({ "code": code_b }))
        .await
        .expect("B joins");
    s.call(
        &a,
        "room_assign",
        json!({ "room": room, "id": 1, "to": b.name, "brief": BRIEF }),
    )
    .await
    .expect("assign");
    s.call(&b, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("ack");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 1, "body": BODY, "status": "failed", "reason": "reason-5c7e" }),
    )
    .await
    .expect("report");
    s.kill().await;

    let mut s = profile.start(T0).await;
    let rooms = s.list().await.to_string();
    assert!(rooms.contains("reason-5c7e"), "the reason: {rooms}");
    assert!(
        rooms.contains("\"result\":\"failed\""),
        "the result: {rooms}"
    );
    let feed = s
        .control(json!({ "type": "room:feed", "room": room, "after": 0 }))
        .await;
    let rows = feed["feed"].as_array().expect("rows");
    assert!(
        rows.iter()
            .any(|r| r["kind"] == "report" && r["status"] == "failed"),
        "the feed: {feed}"
    );
    assert!(
        feed["last"].as_u64() >= Some(3),
        "the numbering goes on: {feed}"
    );
    s.stop().await;
}

/// SPEC-026 AC1 (FR-1): every member shows its wait, by default the old 45 s, and it is the same after a restart.
#[tokio::test]
async fn every_member_has_a_wait_by_default_and_keeps_it_after_a_restart() {
    let profile = Profile::new("roles-wait");
    let mut s = profile.start(T0).await;
    let a = s.token("wait-a").await;
    let b = s.token("wait-b").await;
    let (room, code_a) = s.open(&a, GOAL).await;
    let code_b = s.invite(room, &b, "QA").await;
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("the coordinator joins");
    s.call(&b, "room_join", json!({ "code": code_b }))
        .await
        .expect("B joins");
    let before = s.list().await.to_string();
    assert_eq!(before.matches("\"wait\":45").count(), 2, "{before}");
    s.kill().await;
    let mut s = profile.start(T0).await;
    let after = s.list().await.to_string();
    assert_eq!(after.matches("\"wait\":45").count(), 2, "{after}");
    s.stop().await;
}

const ROLE_MARK: &str = "prompt-4f2a";

/// SPEC-026 AC2 (FR-2): four built-in roles, one of the owner's, kept after a restart; a long prompt and a built-in name are refused.
#[tokio::test]
async fn the_owner_adds_a_role_and_it_stays_after_a_restart() {
    let profile = Profile::new("roles-add");
    let mut s = profile.start(T0).await;
    let a = s.token("roles-a").await;
    let (room, _code) = s.open(&a, GOAL).await;
    let listed = s
        .control(json!({ "type": "room:roles", "room": room }))
        .await;
    assert_eq!(
        listed["roles"].as_array().map(Vec::len),
        Some(4),
        "{listed}"
    );
    let saved = s
        .control(json!({ "type": "room:role", "room": room, "name": "QA", "prompt": format!("Check as QA {ROLE_MARK}") }))
        .await;
    assert_eq!(saved["ok"], true, "{saved}");
    let long = s
        .control(json!({ "type": "room:role", "room": room, "name": "Long", "prompt": "x".repeat(4001) }))
        .await;
    assert_eq!(long["ok"], false, "{long}");
    let builtin = s
        .control(json!({ "type": "room:role", "room": room, "name": "Tester", "prompt": "mine" }))
        .await;
    assert_eq!(builtin["ok"], false, "{builtin}");
    s.kill().await;
    let mut s = profile.start(T0).await;
    let again = s
        .control(json!({ "type": "room:roles", "room": room }))
        .await;
    assert_eq!(again["roles"].as_array().map(Vec::len), Some(5), "{again}");
    assert!(again.to_string().contains(ROLE_MARK), "{again}");
    s.stop().await;
}

/// SPEC-026 AC3 (FR-3): the prompt of a role reaches its agent at the join and at the recovery of the seat, and nobody else.
#[tokio::test]
async fn the_prompt_of_a_role_reaches_only_its_agent() {
    let profile = Profile::new("roles-prompt");
    let mut s = profile.start(T0).await;
    let a = s.token("prompt-a").await;
    let b = s.token("prompt-b").await;
    let (room, code_a) = s.open(&a, GOAL).await;
    let saved = s
        .control(json!({ "type": "room:role", "room": room, "name": "QA", "prompt": format!("Check as QA {ROLE_MARK}") }))
        .await;
    assert_eq!(saved["ok"], true, "{saved}");
    let code_b = s.invite(room, &b, "QA").await;
    let joined_a = s
        .call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("the coordinator joins");
    let joined_b = s
        .call(&b, "room_join", json!({ "code": code_b }))
        .await
        .expect("B joins");
    assert!(
        joined_b.contains(ROLE_MARK),
        "B gets its prompt: {joined_b}"
    );
    assert!(!joined_a.contains(ROLE_MARK), "A does not: {joined_a}");
    let recovered = s
        .call(&b, "room_join", json!({ "room": room }))
        .await
        .expect("B recovers its seat");
    assert!(recovered.contains(ROLE_MARK), "{recovered}");
    let board = s
        .call(&a, "room_board", json!({ "room": room }))
        .await
        .expect("board");
    assert!(
        !board.contains(ROLE_MARK),
        "the board does not show it: {board}"
    );
    let feed = s
        .control(json!({ "type": "room:feed", "room": room, "after": 0 }))
        .await;
    assert!(
        !feed.to_string().contains(ROLE_MARK),
        "the feed does not: {feed}"
    );
    s.stop().await;
}

/// SPEC-026 AC4 (FR-4): the role of a seat changes by the command, its prompt follows, and it is refused while the agent has a task in work.
#[tokio::test]
async fn the_role_of_a_seat_changes_only_while_it_has_no_task_in_work() {
    let profile = Profile::new("roles-seat");
    let mut s = profile.start(T0).await;
    let a = s.token("seat-a").await;
    let b = s.token("seat-b").await;
    let (room, code_a) = s.open(&a, GOAL).await;
    let code_b = s.invite(room, &b, "QA").await;
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("the coordinator joins");
    s.call(&b, "room_join", json!({ "code": code_b }))
        .await
        .expect("B joins");
    let seat =
        |role: &str| json!({ "type": "room:seat", "room": room, "to": b.name, "role": role });
    let unknown = s.control(seat("nobody")).await;
    assert_eq!(unknown["ok"], false, "an unknown role: {unknown}");
    let changed = s.control(seat("reviewer")).await;
    assert_eq!(changed["ok"], true, "{changed}");
    let card = s
        .call(&b, "room_join", json!({ "room": room }))
        .await
        .expect("B recovers its seat");
    assert!(
        card.contains("Ты ревьюер"),
        "the prompt of the new role: {card}"
    );
    assert!(s.list().await.to_string().contains("\"role\":\"reviewer\""));
    s.call(
        &a,
        "room_assign",
        json!({ "room": room, "id": 1, "to": b.name, "brief": BRIEF }),
    )
    .await
    .expect("assign");
    let busy = s.control(seat("executor")).await;
    assert_eq!(busy["ok"], false, "a task is in work: {busy}");
    s.call(&b, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("ack");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 1, "body": BODY, "status": "done" }),
    )
    .await
    .expect("report");
    let free = s.control(seat("executor")).await;
    assert_eq!(free["ok"], true, "the task is reported: {free}");
    s.kill().await;
    let mut s = profile.start(T0).await;
    assert!(s.list().await.to_string().contains("\"role\":\"executor\""));
    s.stop().await;
}

/// SPEC-026 AC5, AC6, AC9 (FR-5, FR-6, FR-9): the coordinator writes a plan of three steps; a step whose dependency is not done is
/// not handed out; a report changes the step; the plan stays after a restart; the text of a report is not shown.
#[tokio::test]
async fn the_plan_gates_its_steps_follows_the_reports_and_survives_a_restart() {
    let profile = Profile::new("plan-steps");
    let mut s = profile.start(T0).await;
    let a = s.token("plan-a").await;
    let b = s.token("plan-b").await;
    let (room, code_a) = s.open(&a, GOAL).await;
    let code_b = s.invite(room, &b, "QA").await;
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("the coordinator joins");
    s.call(&b, "room_join", json!({ "code": code_b }))
        .await
        .expect("B joins");
    let steps = json!([
        { "text": "Write the code step-one-3c1f", "to": b.name },
        { "text": "Test it", "to": b.name, "after": [1] },
        { "text": "Ship it", "after": [1, 2] }
    ]);
    assert!(
        s.call(&b, "room_plan", json!({ "room": room, "steps": steps }))
            .await
            .is_err(),
        "only the coordinator writes the plan"
    );
    s.call(&a, "room_plan", json!({ "room": room, "steps": steps }))
        .await
        .expect("the coordinator writes the plan");
    let step = |id: u64, n: u64| json!({ "room": room, "id": id, "to": b.name, "brief": BRIEF, "step": n });
    assert!(
        s.call(&a, "room_assign", step(2, 2)).await.is_err(),
        "step 2 waits for step 1"
    );
    s.call(&a, "room_assign", step(1, 1))
        .await
        .expect("step 1 has no dependency");
    let board = s
        .call(&a, "room_board", json!({ "room": room }))
        .await
        .expect("board");
    assert!(
        board.contains("step-one-3c1f") && board.contains("\"state\":\"doing\""),
        "{board}"
    );
    s.call(&b, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("ack");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 1, "body": BODY, "status": "failed", "reason": "reason-9d2e" }),
    )
    .await
    .expect("report");
    let board = s
        .call(&a, "room_board", json!({ "room": room }))
        .await
        .expect("board");
    assert!(
        board.contains("\"state\":\"failed\"") && board.contains("reason-9d2e"),
        "{board}"
    );
    assert!(
        !board.contains(BODY_MARK),
        "the text of a report stays closed: {board}"
    );
    assert!(
        s.call(&a, "room_assign", step(2, 2)).await.is_err(),
        "a failed step 1 does not open step 2"
    );
    let other = s
        .call(&b, "room_board", json!({ "room": room }))
        .await
        .expect("board of B");
    assert!(
        !other.contains("step-one-3c1f"),
        "a member does not read the plan: {other}"
    );
    s.kill().await;

    let mut s = profile.start(T0).await;
    let rooms = s.list().await.to_string();
    assert!(
        rooms.contains("step-one-3c1f") && rooms.contains("\"state\":\"failed\""),
        "the plan stays: {rooms}"
    );
    s.call(&a, "room_assign", step(3, 1))
        .await
        .expect("a failed step is handed out again");
    s.call(&b, "room_ack", json!({ "room": room, "id": 3 }))
        .await
        .expect("ack");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 3, "body": BODY, "status": "done" }),
    )
    .await
    .expect("report");
    s.call(&a, "room_assign", step(4, 2))
        .await
        .expect("step 2 opens when step 1 is done");
    s.stop().await;
}

/// SPEC-026 AC7, AC8 (FR-7, FR-8): a failed step goes back to its executor under a new number; after three returns it is not
/// handed out again until the owner has edited it.
#[tokio::test]
async fn a_failed_step_goes_back_three_times_and_then_waits_for_the_owner() {
    let profile = Profile::new("plan-return");
    let mut s = profile.start(T0).await;
    let a = s.token("ret-a").await;
    let b = s.token("ret-b").await;
    let (room, code_a) = s.open(&a, GOAL).await;
    let code_b = s.invite(room, &b, "QA").await;
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("the coordinator joins");
    s.call(&b, "room_join", json!({ "code": code_b }))
        .await
        .expect("B joins");
    let steps = json!([
        { "text": "Write the code", "to": b.name },
        { "text": "Test it", "to": b.name, "after": [1] }
    ]);
    s.call(&a, "room_plan", json!({ "room": room, "steps": steps }))
        .await
        .expect("the plan");
    let step = |id: u64, n: u64| json!({ "room": room, "id": id, "to": b.name, "brief": BRIEF, "step": n });
    for id in 1..=4u64 {
        s.call(&a, "room_assign", step(id, 1))
            .await
            .expect("the step is handed out, and again after a failure");
        s.call(&b, "room_ack", json!({ "room": room, "id": id }))
            .await
            .expect("ack");
        s.call(
            &b,
            "room_report",
            json!({ "room": room, "id": id, "body": BODY, "status": "failed", "reason": "reason-4b7a" }),
        )
        .await
        .expect("report");
        let board = s
            .call(&a, "room_board", json!({ "room": room }))
            .await
            .expect("board");
        assert!(
            board.contains("reason-4b7a"),
            "the coordinator reads the reason: {board}"
        );
        if id == 1 {
            assert!(
                board.contains("step: 1") && board.contains("room_assign"),
                "the coordinator is told to hand the step out again: {board}"
            );
        }
    }
    let board = s
        .call(&a, "room_board", json!({ "room": room }))
        .await
        .expect("board");
    assert!(
        board.contains("\"returns\":3"),
        "three returns are counted: {board}"
    );
    assert!(
        board.contains("больше не возвращается"),
        "the coordinator is told that the owner decides: {board}"
    );
    assert!(
        s.call(&a, "room_assign", step(5, 1)).await.is_err(),
        "a fourth return is refused"
    );
    let edited = s
        .control(json!({ "type": "room:step", "room": room, "id": 1, "text": "Write the code again", "to": b.name }))
        .await;
    assert_eq!(edited["ok"], true, "{edited}");
    s.call(&a, "room_assign", step(5, 1))
        .await
        .expect("after the edit of the owner the step goes out again");
    s.call(&b, "room_ack", json!({ "room": room, "id": 5 }))
        .await
        .expect("ack");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 5, "body": BODY, "status": "failed", "reason": "reason-4b7a" }),
    )
    .await
    .expect("report");
    s.call(&a, "room_assign", step(6, 1))
        .await
        .expect("the count started over: the step goes back once more");
    s.call(&b, "room_ack", json!({ "room": room, "id": 6 }))
        .await
        .expect("ack");
    s.call(
        &b,
        "room_report",
        json!({ "room": room, "id": 6, "body": BODY, "status": "done" }),
    )
    .await
    .expect("report");
    s.call(&a, "room_assign", step(7, 2))
        .await
        .expect("the step after it opens when it is done");
    s.stop().await;
}
