//! SPEC-021-rooms-2, AC2 (FR-3, FR-4): the state of the rooms lives on disk and survives a restart
//! of the server, the codes of invitations do not, and a closed, erased or abandoned room leaves the
//! disk. A real server process on a throwaway profile: its own root, which is also its working
//! folder, `LOCALAPPDATA` inside that root (so that only the protection of the server's own folder,
//! not the sandbox of the root, keeps the state from the file tools), its own audit file and port,
//! and a missing environment file in a folder of its own outside the root (the server reserves the
//! whole folder of `DOTENV_PATH`). The owner speaks on the control pipe, the agents over `/mcp`
//! with their named tokens.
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

/// The debug clock of the rooms (`MCP_ROOMS_NOW_MS`): a fixed moment, so that no invitation ends
/// while a test runs.
const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const WEEK: u64 = 7 * 24 * 60 * MINUTE;
/// The texts of the tests, each with a marker in plain ASCII, whatever a file does with the rest.
const GOAL: &str = "Проверить инструкцию goal-5d1c";
const GOAL_MARK: &str = "goal-5d1c";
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
            .env("MCP_ROOMS_NOW_MS", now_ms.to_string())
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

    /// A room with `GOAL` and `coordinator`: its number and the coordinator's code.
    async fn open(&mut self, coordinator: &Agent) -> (u64, String) {
        let opened = self
            .control(json!({ "type": "room:open", "coordinator": coordinator.id, "goal": GOAL }))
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
/// leaves the disk and does not come back.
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
    let (room, code_a) = s.open(&a).await;
    let code_b = s.invite(room, &b, "QA").await;
    let code_c = s.invite(room, &c, "Docs").await;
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
        ("the hash of the coordinator's code", sha256(&code_a)),
        ("the hash of B's code", sha256(&code_b)),
        ("the hash of C's code", sha256(&code_c)),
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
    s.stop().await;

    let mut s = profile.start(T0).await;
    assert!(
        goals(&s.list().await).is_empty(),
        "a closed room came back after a restart"
    );
    s.stop().await;
}

/// FR-4: a room nobody touched for seven days is erased from memory and from disk, and the audit
/// tells it; a minute before that it is still there.
#[tokio::test]
async fn a_room_without_events_for_seven_days_is_erased() {
    let profile = Profile::new("expire");
    let mut s = profile.start(T0).await;
    let a = s.token("expire-a").await;
    s.open(&a).await;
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

/// FR-4: the owner erases a room before closing it: it leaves memory and disk at once and does not
/// come back after a restart.
#[tokio::test]
async fn the_owner_erases_an_open_room_at_once() {
    let profile = Profile::new("erase");
    let mut s = profile.start(T0).await;
    let a = s.token("erase-a").await;
    let (room, _) = s.open(&a).await;
    let room_files = profile.holding(GOAL_MARK);
    let erased = s
        .control(json!({ "type": "room:erase", "room": room }))
        .await;
    assert_eq!(erased["ok"], true, "room:erase: {}", shown(&erased));
    assert!(
        goals(&s.list().await).is_empty(),
        "an erased room is still listed"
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
    s.stop().await;

    let mut s = profile.start(T0).await;
    assert!(
        goals(&s.list().await).is_empty(),
        "an erased room came back after a restart"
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
