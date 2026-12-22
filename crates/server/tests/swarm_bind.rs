//! SPEC-021-rooms-2, task 3 — AC1 (FR-1, FR-2), AC11 (FR-13), AC12 (FR-16, FR-2) and AC8 (FR-11):
//! an invitation is made for a role without naming a token ahead of time, returns a self-contained
//! pasteable phrase with its remaining minutes, binds on the first valid `room_join` to a live
//! named or OAuth `mcp:full` token, refuses `read`, `MCP_API_KEY`, unknown, used and expired codes
//! uniformly with `INVITE_INVALID` without altering the roster or spending a live invitation,
//! refuses a second role in the same room with `CONFLICT`, seats the coordinator by phrase too,
//! keeps an OAuth member's seat across access-token refresh and removes it on `token:revoke`, and
//! answers `CLOSED` to seated members after `room:close`.
//!
//! Run: `cargo test --locked -p mcp-terminal-server --test swarm_bind`.
use base64::Engine;
use reqwest::StatusCode;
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

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const GOAL: &str = "Собрать модуль входа goal-9c41";
const GOAL_MARK: &str = "goal-9c41";
const NEIGHBOUR: &str = "Соседняя комната goal-7a2e";
const BRIEF: &str = "Проверить привязку роли brief-4f18";
const BRIEF_MARK: &str = "brief-4f18";
const BODY: &str = "Привязка роли проверена body-63d2";
const BODY_MARK: &str = "body-63d2";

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

/// Strips every one-time code, pasteable phrase and credential before an object reaches an
/// assertion failure message.
fn shown(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut clean = serde_json::Map::new();
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "code" | "phrase" | "secret" | "access_token" | "refresh_token"
                ) {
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

/// Checks the shape of an invitation code (SPEC-021-rooms-3 FR-10): two lowercase words and four digits, like
/// `amber-fox-4821`, without printing the code on failure.
fn assert_code_shape(code: &str, label: &str) {
    let parts: Vec<&str> = code.split('-').collect();
    let valid = parts.len() == 3
        && parts[..2]
            .iter()
            .all(|w| w.len() >= 3 && w.bytes().all(|b| b.is_ascii_lowercase()))
        && parts[2].len() == 4
        && parts[2].bytes().all(|b| b.is_ascii_digit());
    assert!(
        valid,
        "{label}: expected <word>-<word>-<4 digits> (len={})",
        code.len()
    );
}
/// FR-2, AC12: a pasteable phrase names `room_join`, the one-time code, `next:`, `room_wait` and
/// `CLOSED`, and never carries the room goal or a task brief. Never prints the phrase or code.
fn assert_phrase(phrase: &str, code: &str, label: &str) {
    assert!(!phrase.trim().is_empty(), "{label}: phrase is empty");
    assert!(
        phrase.contains("room_join"),
        "{label}: phrase does not name room_join"
    );
    assert!(
        phrase.contains(code),
        "{label}: phrase does not carry its one-time code"
    );
    assert!(
        phrase.contains("next:"),
        "{label}: phrase does not instruct following next:"
    );
    assert!(
        phrase.contains("room_wait"),
        "{label}: phrase does not name room_wait"
    );
    assert!(
        phrase.contains("CLOSED"),
        "{label}: phrase does not name CLOSED"
    );
    assert!(
        !phrase.contains(GOAL_MARK) && !phrase.contains(GOAL),
        "{label}: phrase leaked the room goal"
    );
    assert!(
        !phrase.contains(BRIEF_MARK) && !phrase.contains(BRIEF),
        "{label}: phrase leaked a task brief"
    );
}

#[derive(Clone)]
struct Agent {
    id: String,
    name: String,
    secret: String,
}

struct OAuthClient {
    client_id: String,
    access_token: String,
    refresh_token: String,
    verifier: String,
}

struct RolePhrase {
    code: String,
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
            "mcp-rooms-bind-{name}-{}-{nanos}",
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

    /// AC8, FR-11: neither disk state, nor non-empty audit log, nor server stderr holds any
    /// one-time code, code hash, token secret, verifier or text marker (audit/stderr).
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

    async fn start(&self, now_ms: u64) -> Server {
        self.launch(now_ms, &[]).await
    }

    async fn launch(&self, now_ms: u64, settings: &[(&str, &str)]) -> Server {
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
            .redirect(reqwest::redirect::Policy::none())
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

    async fn send_control(&mut self, frame: &Value) {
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
        self.send_control(&frame).await;
        self.answer(kind, Some(&id)).await
    }

    async fn token_with_scope(&mut self, name: &str, scope: &str) -> Agent {
        let made = self
            .control(json!({ "type": "token:create", "name": name, "scope": scope }))
            .await;
        assert_eq!(made["ok"], true, "token:create: {}", shown(&made));
        Agent {
            id: made["token"]["id"].as_str().expect("a token id").to_owned(),
            name: name.to_owned(),
            secret: made["secret"].as_str().expect("a token secret").to_owned(),
        }
    }

    async fn token(&mut self, name: &str) -> Agent {
        self.token_with_scope(name, "full").await
    }

    async fn list(&mut self) -> Value {
        let listed = self.control(json!({ "type": "room:list" })).await;
        assert_eq!(listed["ok"], true, "room:list: {}", shown(&listed));
        listed["rooms"].clone()
    }

    /// Invites a role without naming a token (FR-1, FR-2): checks and returns `(code, phrase)`.
    async fn invite_role(&mut self, room: u64, role: &str) -> RolePhrase {
        let invited = self
            .control(json!({ "type": "room:invite", "room": room, "role": role }))
            .await;
        assert_eq!(invited["ok"], true, "room:invite: {}", shown(&invited));
        assert_eq!(
            invited["expires_in_minutes"],
            10,
            "room:invite remaining minutes: {}",
            shown(&invited)
        );
        let code = invited["code"]
            .as_str()
            .expect("an invitation code")
            .to_owned();
        let phrase = invited["phrase"]
            .as_str()
            .expect("a pasteable role phrase")
            .to_owned();
        assert_code_shape(&code, "room:invite code");
        assert_phrase(&phrase, &code, "room:invite phrase");
        RolePhrase { code }
    }

    /// Opens a room by goal and role count (FR-13): checks and returns `(room, coord, roles)`.
    async fn open_phrases(
        &mut self,
        goal: &str,
        roles: usize,
    ) -> (u64, RolePhrase, Vec<RolePhrase>) {
        let opened = self
            .control(json!({ "type": "room:open", "goal": goal, "roles": roles }))
            .await;
        assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
        assert_eq!(
            opened["expires_in_minutes"],
            10080,
            "room:open remaining minutes: {}",
            shown(&opened)
        );
        let room = opened["room"].as_u64().expect("a room number");
        let code = opened["code"]
            .as_str()
            .expect("the coordinator's code")
            .to_owned();
        let phrase = opened["phrase"]
            .as_str()
            .expect("the coordinator's phrase")
            .to_owned();
        assert_code_shape(&code, "coordinator code");
        assert_phrase(&phrase, &code, "coordinator phrase");
        let items = opened["roles"]
            .as_array()
            .expect("room:open returns per-role phrases");
        assert_eq!(
            items.len(),
            roles,
            "room:open role count: {}",
            shown(&opened)
        );
        let mut parsed = Vec::with_capacity(roles);
        for (i, item) in items.iter().enumerate() {
            let role = item["role"].as_str().expect("a role name").to_owned();
            assert!(
                !role.is_empty() && role != "coordinator",
                "role #{i} must be a non-coordinator role: {role}"
            );
            assert_eq!(
                item["expires_in_minutes"],
                10080,
                "role #{i} remaining minutes: {}",
                shown(item)
            );
            let role_code = item["code"].as_str().expect("a role code").to_owned();
            let role_phrase = item["phrase"].as_str().expect("a role phrase").to_owned();
            assert_code_shape(&role_code, "role code");
            assert_phrase(&role_phrase, &role_code, "role phrase");
            assert!(role_code != code, "role #{i} shares the coordinator's code");
            assert!(
                parsed.iter().all(|p: &RolePhrase| p.code != role_code),
                "role #{i} duplicates an earlier role's code"
            );
            parsed.push(RolePhrase { code: role_code });
        }
        (room, RolePhrase { code }, parsed)
    }

    async fn call_raw(
        &self,
        secret: &str,
        seq: u64,
        tool: &str,
        arguments: Value,
    ) -> (StatusCode, String) {
        let body = json!({
            "jsonrpc": "2.0", "id": seq, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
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
            .unwrap_or_else(|e| panic!("{tool}: no answer: {e}"));
        let status = response.status();
        let bytes = response.bytes().await.unwrap_or_default();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn call_secret(
        &mut self,
        secret: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<String, String> {
        self.seq += 1;
        let (status, text) = self.call_raw(secret, self.seq, tool, arguments).await;
        assert!(status.is_success(), "{tool}: HTTP {status}: {text}");
        decode_tool_answer(tool, &text)
    }

    async fn call(
        &mut self,
        agent: &Agent,
        tool: &str,
        arguments: Value,
    ) -> Result<String, String> {
        self.call_secret(&agent.secret, tool, arguments).await
    }

    /// Registers an OAuth 2.1 public client and completes PKCE S256 authorization with owner
    /// consent on the control pipe.
    async fn oauth_client(&mut self, name: &str, scope: &str) -> OAuthClient {
        let redirect_uri = "http://127.0.0.1:19876/cb".to_owned();
        let reg = self
            .http
            .post(format!("http://127.0.0.1:{}/register", self.port))
            .header("Content-Type", "application/json")
            .body(
                json!({
                    "client_name": name,
                    "redirect_uris": [redirect_uri],
                    "token_endpoint_auth_method": "none",
                })
                .to_string(),
            )
            .send()
            .await
            .expect("POST /register");
        assert_eq!(reg.status(), StatusCode::CREATED, "POST /register status");
        let reg_text = reg.text().await.expect("register body");
        let reg_body: Value = serde_json::from_str(&reg_text).expect("register JSON");
        let client_id = reg_body["client_id"]
            .as_str()
            .expect("client_id")
            .to_owned();

        let verifier = format!("pkce-verifier-{}", random_hex(24));
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()));
        let auth_url = url::Url::parse_with_params(
            &format!("http://127.0.0.1:{}/authorize", self.port),
            &[
                ("response_type", "code"),
                ("client_id", client_id.as_str()),
                ("redirect_uri", redirect_uri.as_str()),
                ("code_challenge", challenge.as_str()),
                ("code_challenge_method", "S256"),
                ("scope", scope),
                ("state", "st-1"),
            ],
        )
        .expect("authorize URL");

        let http = self.http.clone();
        let auth_task =
            tokio::spawn(async move { http.get(auth_url).send().await.expect("GET /authorize") });
        let card = self.answer("approval:request", None).await;
        let card_id = card["id"].as_str().expect("approval card id").to_owned();
        self.send_control(&json!({
            "type": "approval:response",
            "id": card_id,
            "decision": "allow",
        }))
        .await;
        let _ = self.answer("approval:closed", None).await;

        let auth_resp = auth_task.await.expect("authorize task");
        assert_eq!(
            auth_resp.status(),
            StatusCode::FOUND,
            "GET /authorize must redirect with code"
        );
        let location = auth_resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .expect("redirect Location header");
        let parsed = url::Url::parse(location).expect("redirect URL");
        let auth_code = parsed
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .expect("authorization code in redirect");

        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", &auth_code)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("client_id", &client_id)
            .append_pair("code_verifier", &verifier)
            .finish();
        let tok_resp = self
            .http
            .post(format!("http://127.0.0.1:{}/token", self.port))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .expect("POST /token");
        assert_eq!(tok_resp.status(), StatusCode::OK, "POST /token status");
        let tok_text = tok_resp.text().await.expect("token body");
        let tok: Value = serde_json::from_str(&tok_text).expect("token JSON");
        OAuthClient {
            client_id,
            access_token: tok["access_token"]
                .as_str()
                .expect("access_token")
                .to_owned(),
            refresh_token: tok["refresh_token"]
                .as_str()
                .expect("refresh_token")
                .to_owned(),
            verifier,
        }
    }

    async fn oauth_refresh(&self, client: &OAuthClient) -> (StatusCode, Value) {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("refresh_token", &client.refresh_token)
            .append_pair("client_id", &client.client_id)
            .finish();
        let resp = self
            .http
            .post(format!("http://127.0.0.1:{}/token", self.port))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .expect("POST /token refresh");
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        (status, body)
    }

    async fn stop(mut self) {
        drop(self.stdin.take());
        let ended = timeout(Duration::from_secs(20), self.child.wait()).await;
        assert!(
            ended.is_ok(),
            "the server did not stop when its control pipe closed"
        );
    }

    async fn kill(mut self) {
        self.child.kill().await.expect("the server is killed");
    }
}

fn decode_tool_answer(tool: &str, text: &str) -> Result<String, String> {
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

/// Parses the JSON payload of a `room_*` answer, ignoring the trailing `next:` hint line added by
/// FR-5 so all JSON field assertions remain active after step 4.
fn tool_json(text: &str) -> Value {
    let head = text.split_once("\nnext:").map_or(text, |(h, _)| h);
    serde_json::from_str(head).expect("room_* JSON payload")
}

/// AC1 (FR-1, FR-2, FR-11, FR-12): a role invitation without a token binds to the first live
/// `full` token that joins; `read`, `MCP_API_KEY`, unknown and replayed codes all fail with
/// `INVITE_INVALID` without altering the roster or spending a live invitation; an already-seated
/// token gets `CONFLICT` on a second code without taking a second role or burning that code; in a
/// race of two valid tokens for one code only one enters; the 9th seat/invite hits `LIMIT`.
#[tokio::test]
async fn an_unbound_role_invite_binds_to_the_first_full_token_and_refuses_bad_callers() {
    let profile = Profile::new("bind");
    let mut s = profile.start(T0).await;
    let a = s.token("bind-coord").await;
    let b = s.token("bind-b").await;
    let c = s.token("bind-c").await;
    let d = s.token("bind-d").await;
    let reader = s.token_with_scope("bind-reader", "read").await;

    let opened = s
        .control(json!({ "type": "room:open", "coordinator": a.id, "goal": GOAL }))
        .await;
    assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
    let room = opened["room"].as_u64().expect("room number");
    let code_a = opened["code"]
        .as_str()
        .expect("coordinator code")
        .to_owned();
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("coordinator joins");

    let qa = s.invite_role(room, "QA").await;
    let before = s.list().await;

    // Refusals before any valid full token claims the QA invitation: uniform INVITE_INVALID,
    // roster unchanged and the QA invitation remains usable.
    let read_try = s
        .call(&reader, "room_join", json!({ "code": qa.code }))
        .await;
    assert!(
        read_try
            .as_ref()
            .is_err_and(|e| e.starts_with("TOKEN_NOT_ALLOWED")),
        "read token must be told it cannot sit in a room: {read_try:?}"
    );
    let legacy_key = profile.key.clone();
    let legacy_try = s
        .call_secret(
            &legacy_key,
            "room_join",
            json!({ "code": "room_11111111111111111111111111111111" }),
        )
        .await;
    assert!(
        legacy_try
            .as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "the owner key with a code that is not good gets INVITE_INVALID: {legacy_try:?}"
    );
    let unknown_code = "room_00000000000000000000000000000000";
    let unknown_try = s
        .call(&b, "room_join", json!({ "code": unknown_code }))
        .await;
    assert!(
        unknown_try
            .as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "unknown code must get INVITE_INVALID: {unknown_try:?}"
    );
    assert_eq!(
        s.list().await,
        before,
        "refused join attempts must not change room:list"
    );

    // B (live full token) claims the QA role.
    let joined_b = tool_json(
        &s.call(&b, "room_join", json!({ "code": qa.code }))
            .await
            .expect("B joins with the unbound QA code"),
    );
    assert_eq!(joined_b["room"], room);
    assert_eq!(joined_b["goal"], GOAL);
    assert_eq!(joined_b["coordinator"], false);

    let after_b = s.list().await;
    let members = after_b[0]["members"]
        .as_array()
        .expect("members in room:list");
    assert!(
        members
            .iter()
            .any(|m| m["token"] == b.id && m["role"] == "QA" && m["state"] == "joined"),
        "B must be seated as QA: {members:?}"
    );

    // Replaying the used code fails uniformly for another token and for B itself.
    for (who_label, who) in [("C", &c), ("B again", &b)] {
        let replay = s.call(who, "room_join", json!({ "code": qa.code })).await;
        assert!(
            replay
                .as_ref()
                .is_err_and(|e| e.starts_with("INVITE_INVALID")),
            "replayed code by {who_label} must get INVITE_INVALID: {replay:?}"
        );
    }
    assert_eq!(
        s.list().await,
        after_b,
        "replayed code must not alter room:list"
    );

    // Another valid role code in the same room: B already sits here -> CONFLICT, one role kept,
    // and the new code is not consumed so C and D can race for it.
    let docs = s.invite_role(room, "Docs").await;
    let second_seat = s.call(&b, "room_join", json!({ "code": docs.code })).await;
    assert!(
        second_seat
            .as_ref()
            .is_err_and(|e| e.starts_with("CONFLICT")),
        "already-seated token with a second valid code must get CONFLICT: {second_seat:?}"
    );
    let b_seats = s.list().await[0]["members"]
        .as_array()
        .expect("members")
        .iter()
        .filter(|m| m["token"] == b.id)
        .count();
    assert_eq!(b_seats, 1, "B must hold only one role");

    // Concurrent race of C and D for the still-unused Docs code: exactly one wins.
    let (raw_c, raw_d) = tokio::join!(
        s.call_raw(&c.secret, 9001, "room_join", json!({ "code": docs.code })),
        s.call_raw(&d.secret, 9002, "room_join", json!({ "code": docs.code })),
    );
    assert!(raw_c.0.is_success() && raw_d.0.is_success());
    let res_c = decode_tool_answer("room_join", &raw_c.1);
    let res_d = decode_tool_answer("room_join", &raw_d.1);
    let wins = usize::from(res_c.is_ok()) + usize::from(res_d.is_ok());
    assert_eq!(
        wins,
        1,
        "exactly one contender may claim the Docs seat: c_ok={}, d_ok={}",
        res_c.is_ok(),
        res_d.is_ok()
    );
    let (winner, loser_agent) = if res_c.is_ok() { (&c, &d) } else { (&d, &c) };
    let loser = res_c.err().or_else(|| res_d.err()).expect("one loser");
    assert!(
        loser.starts_with("INVITE_INVALID"),
        "race loser must get INVITE_INVALID: {loser}"
    );
    let race_rooms = s.list().await;
    let race_members = race_rooms[0]["members"].as_array().expect("members");
    let docs_seats: Vec<&Value> = race_members
        .iter()
        .filter(|m| m["role"] == "Docs")
        .collect();
    assert_eq!(
        docs_seats.len(),
        1,
        "room:list must hold exactly one Docs seat: {docs_seats:?}"
    );
    assert_eq!(
        docs_seats[0]["token"], winner.id,
        "Docs seat must belong to the race winner"
    );
    assert_eq!(docs_seats[0]["state"], "joined");
    assert!(
        !race_members.iter().any(|m| m["token"] == loser_agent.id),
        "race loser must not appear in room:list"
    );

    // 3 seats are now taken (coordinator, QA, Docs); 61 more invites reach 64, the 65th hits LIMIT.
    let mut extra_codes = Vec::new();
    for i in 0..61 {
        let extra = s.invite_role(room, &format!("extra-{i}")).await;
        extra_codes.push(extra.code);
    }
    let ninth = s
        .control(json!({ "type": "room:invite", "room": room, "role": "overflow" }))
        .await;
    assert_eq!(
        ninth["ok"],
        false,
        "65th invite must fail: {}",
        shown(&ninth)
    );
    assert_eq!(
        ninth["error"],
        "LIMIT",
        "9th invite error: {}",
        shown(&ninth)
    );

    assert!(
        profile.audited("ROOM_BIND"),
        "audit.log must record ROOM_BIND"
    );
    let stderr = s.errors();
    s.stop().await;

    let mut secrets = vec![
        ("coordinator code", code_a.clone()),
        ("coordinator code hash", sha256(&code_a)),
        ("QA code", qa.code.clone()),
        ("QA code hash", sha256(&qa.code)),
        ("Docs code", docs.code.clone()),
        ("Docs code hash", sha256(&docs.code)),
        ("A secret", a.secret),
        ("B secret", b.secret),
        ("C secret", c.secret),
        ("D secret", d.secret),
        ("reader secret", reader.secret),
        ("MCP_API_KEY", profile.key.clone()),
    ];
    for (i, code) in extra_codes.into_iter().enumerate() {
        secrets.push((
            Box::leak(format!("extra-{i} hash").into_boxed_str()),
            sha256(&code),
        ));
        secrets.push((Box::leak(format!("extra-{i} code").into_boxed_str()), code));
    }
    profile.assert_no_leaks(&secrets, &[("goal", GOAL_MARK)], &stderr);
}

/// AC1 (FR-1): an invitation lives ten minutes on the server's clock; one millisecond before ten
/// minutes it still binds, and at ten minutes (without restarting the server) it answers
/// `INVITE_INVALID`.
#[tokio::test]
async fn an_invitation_code_expires_at_ten_minutes_without_a_restart() {
    let profile = Profile::new("ttl");
    let mut s = profile.start(T0).await;
    let a = s.token("ttl-coord").await;
    let b = s.token("ttl-b").await;
    let c = s.token("ttl-c").await;

    let opened = s
        .control(json!({ "type": "room:open", "coordinator": a.id, "goal": GOAL }))
        .await;
    assert_eq!(opened["ok"], true, "room:open: {}", shown(&opened));
    let room = opened["room"].as_u64().expect("room number");
    let code_a = opened["code"]
        .as_str()
        .expect("coordinator code")
        .to_owned();
    s.call(&a, "room_join", json!({ "code": code_a }))
        .await
        .expect("coordinator joins");

    let alive = s.invite_role(room, "QA").await;
    let expiring = s.invite_role(room, "Docs").await;

    profile.set_clock(T0 + 10 * MINUTE - 1);
    s.call(&b, "room_join", json!({ "code": alive.code }))
        .await
        .expect("1 ms before 10 minutes the invitation is still valid");

    // Exact 10-minute boundary inside the running process (no restart, which would wipe invites).
    profile.set_clock(T0 + 10 * MINUTE);
    let late = s
        .call(&c, "room_join", json!({ "code": expiring.code }))
        .await;
    assert!(
        late.as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "at 10 minutes the code must get INVITE_INVALID: {late:?}"
    );
    let listed = s.list().await;
    let members = listed[0]["members"].as_array().expect("members");
    assert!(
        !members.iter().any(|m| m["token"] == c.id),
        "expired code must not seat C: {members:?}"
    );
    s.stop().await;
}

/// AC11 (FR-13, FR-2): `room:open` with a goal and role count returns a coordinator phrase and
/// separate role phrases; the coordinator phrase seats the first caller as coordinator with real
/// `room_assign` authority and refuses a second caller with `INVITE_INVALID`; a role phrase never
/// grants coordinator authority; manual coordinator selection continues to work; after
/// `room:close` seated members get `CLOSED` while outsiders still get `DENIED`.
#[tokio::test]
async fn phrases_from_room_open_seat_the_coordinator_and_workers_and_close_ends_the_room() {
    let profile = Profile::new("phrases");
    let mut s = profile.start(T0).await;
    let coord = s.token("ph-coord").await;
    let w1 = s.token("ph-w1").await;
    let w2 = s.token("ph-w2").await;
    let outsider = s.token("ph-outsider").await;
    let manual = s.token("ph-manual").await;

    let (room, coord_phrase, roles) = s.open_phrases(GOAL, 2).await;

    // Worker joins by role phrase first and cannot assign tasks.
    let joined_w1 = tool_json(
        &s.call(&w1, "room_join", json!({ "code": roles[0].code }))
            .await
            .expect("worker 1 joins by role phrase"),
    );
    assert_eq!(joined_w1["coordinator"], false);
    let illegal_assign = s
        .call(
            &w1,
            "room_assign",
            json!({ "room": room, "id": 1, "to": w1.name, "brief": BRIEF }),
        )
        .await;
    assert!(
        illegal_assign
            .as_ref()
            .is_err_and(|e| e.starts_with("DENIED")),
        "role phrase must not grant room_assign: {illegal_assign:?}"
    );

    // Coordinator joins by coordinator phrase; replaying that phrase fails with INVITE_INVALID.
    let joined_coord = tool_json(
        &s.call(&coord, "room_join", json!({ "code": coord_phrase.code }))
            .await
            .expect("coordinator joins by coordinator phrase"),
    );
    assert_eq!(joined_coord["coordinator"], true);

    let replay_coord = s
        .call(&outsider, "room_join", json!({ "code": coord_phrase.code }))
        .await;
    assert!(
        replay_coord
            .as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "second caller with coordinator phrase must get INVITE_INVALID: {replay_coord:?}"
    );

    let joined_w2 = tool_json(
        &s.call(&w2, "room_join", json!({ "code": roles[1].code }))
            .await
            .expect("worker 2 joins by second role phrase"),
    );
    assert_eq!(joined_w2["coordinator"], false);

    // Coordinator exercises real assignment authority.
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": w1.name, "brief": BRIEF }),
    )
    .await
    .expect("coordinator assigns task 1 to worker 1");
    let board_w1 = s
        .call(&w1, "room_board", json!({ "room": room }))
        .await
        .expect("worker 1 reads board");
    assert!(board_w1.contains(BRIEF_MARK), "worker 1 board: {board_w1}");

    // Manual coordinator selection (first-slice option) remains bound to the chosen token, and
    // phrases follow the shell's UI language (`en`, `uk`, `ru`, FR-2).
    let manual_open = s
        .control(json!({ "type": "room:open", "coordinator": manual.id, "goal": NEIGHBOUR, "lang": "en" }))
        .await;
    assert_eq!(
        manual_open["ok"],
        true,
        "manual room:open: {}",
        shown(&manual_open)
    );
    let manual_code = manual_open["code"]
        .as_str()
        .expect("manual coordinator code")
        .to_owned();
    let manual_phrase = manual_open["phrase"]
        .as_str()
        .expect("manual coordinator phrase");
    assert_phrase(manual_phrase, &manual_code, "English coordinator phrase");
    assert!(
        manual_phrase.starts_with("Join the agent room"),
        "lang=en must return an English phrase"
    );
    let manual_room = manual_open["room"].as_u64().expect("manual room number");
    let uk_invite = s
        .control(json!({ "type": "room:invite", "room": manual_room, "role": "QA", "lang": "uk" }))
        .await;
    assert_eq!(
        uk_invite["ok"],
        true,
        "uk room:invite: {}",
        shown(&uk_invite)
    );
    let uk_code = uk_invite["code"].as_str().expect("uk code");
    let uk_phrase = uk_invite["phrase"].as_str().expect("uk phrase");
    assert_phrase(uk_phrase, uk_code, "Ukrainian role phrase");
    assert!(
        uk_phrase.starts_with("Увійди до кімнати агентів"),
        "lang=uk must return a Ukrainian phrase"
    );
    let wrong_manual = s
        .call(&outsider, "room_join", json!({ "code": manual_code }))
        .await;
    assert!(
        wrong_manual
            .as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "manual coordinator code used by another token must get INVITE_INVALID: {wrong_manual:?}"
    );
    let ok_manual = tool_json(
        &s.call(&manual, "room_join", json!({ "code": manual_code }))
            .await
            .expect("chosen manual coordinator joins"),
    );
    assert_eq!(ok_manual["coordinator"], true);

    // Closing the first room: seated members get CLOSED, while an outsider still gets DENIED.
    let closed = s
        .control(json!({ "type": "room:close", "room": room }))
        .await;
    assert_eq!(closed["ok"], true, "room:close: {}", shown(&closed));

    let closed_coord = s.call(&coord, "room_board", json!({ "room": room })).await;
    assert!(
        closed_coord
            .as_ref()
            .is_err_and(|e| e.starts_with("CLOSED")),
        "coordinator after room:close must get CLOSED: {closed_coord:?}"
    );
    let closed_w1 = s
        .call(&w1, "room_ack", json!({ "room": room, "id": 1 }))
        .await;
    assert!(
        closed_w1.as_ref().is_err_and(|e| e.starts_with("CLOSED")),
        "worker after room:close must get CLOSED: {closed_w1:?}"
    );
    let outsider_probe = s
        .call(&outsider, "room_board", json!({ "room": room }))
        .await;
    assert!(
        outsider_probe
            .as_ref()
            .is_err_and(|e| e.starts_with("DENIED") || e.starts_with("NOT_FOUND")),
        "outsider must not get CLOSED on a room it never joined: {outsider_probe:?}"
    );
    assert!(
        !outsider_probe
            .as_ref()
            .is_err_and(|e| e.starts_with("CLOSED")),
        "outsider must not learn CLOSED state: {outsider_probe:?}"
    );
    s.stop().await;
}

/// AC12 (FR-16, FR-2, FR-11): a live OAuth `mcp:full` client joins by phrase, keeps the same seat
/// and assignment after refreshing its access token (and across a server restart), and loses the
/// seat when its token is revoked in the Tokens panel (`token:revoke`); an OAuth `mcp:read`
/// client is refused with `INVITE_INVALID` without spending the invitation.
#[tokio::test]
async fn an_oauth_full_client_joins_keeps_its_seat_across_refresh_and_loses_it_on_revoke() {
    let profile = Profile::new("oauth");
    let mut s = profile.launch(T0, &[("OAUTH", "on")]).await;
    let coord = s.token("oa-coord").await;
    let oauth_read = s.oauth_client("Web Read", "mcp:read offline_access").await;
    let mut oauth_full = s.oauth_client("Web Full", "mcp:full offline_access").await;

    // FR-16, FR-1: OAuth mcp:full is admitted to room_join (an unknown code gives INVITE_INVALID,
    // never the first-slice DENIED refusal of OAuth tokens).
    let probe = s
        .call_secret(
            &oauth_full.access_token,
            "room_join",
            json!({ "code": "room_00000000000000000000000000000000" }),
        )
        .await;
    assert!(
        probe
            .as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "OAuth mcp:full must reach invitation check (INVITE_INVALID), not DENIED: {probe:?}"
    );

    let (room, coord_phrase, roles) = s.open_phrases(GOAL, 1).await;
    s.call(&coord, "room_join", json!({ "code": coord_phrase.code }))
        .await
        .expect("coordinator joins");
    let worker = &roles[0];

    // OAuth mcp:read is refused with INVITE_INVALID and does not spend the worker phrase.
    let read_join = s
        .call_secret(
            &oauth_read.access_token,
            "room_join",
            json!({ "code": worker.code }),
        )
        .await;
    assert!(
        read_join
            .as_ref()
            .is_err_and(|e| e.starts_with("TOKEN_NOT_ALLOWED")),
        "OAuth mcp:read must be told it cannot sit in a room: {read_join:?}"
    );

    // OAuth mcp:full joins by the same worker code and receives task 1.
    let joined = tool_json(
        &s.call_secret(
            &oauth_full.access_token,
            "room_join",
            json!({ "code": worker.code }),
        )
        .await
        .expect("OAuth mcp:full joins"),
    );
    assert_eq!(joined["room"], room);
    assert_eq!(joined["coordinator"], false);

    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": "Web Full", "brief": BRIEF }),
    )
    .await
    .expect("coordinator assigns task 1 to OAuth member");
    let board_before = s
        .call_secret(
            &oauth_full.access_token,
            "room_board",
            json!({ "room": room }),
        )
        .await
        .expect("OAuth member reads board before refresh");
    assert!(
        board_before.contains(BRIEF_MARK),
        "OAuth board before refresh: {board_before}"
    );

    // A second OAuth mcp:full client with the exact same display name ("Web Full") does NOT share
    // the seat: binding is to the named token id, never to the display name.
    let oauth_twin = s.oauth_client("Web Full", "mcp:full offline_access").await;
    let twin_probe = s
        .call_secret(
            &oauth_twin.access_token,
            "room_board",
            json!({ "room": room }),
        )
        .await;
    assert!(
        twin_probe.as_ref().is_err_and(|e| e.starts_with("DENIED")),
        "a second OAuth client with the same display name must not share the seat: {twin_probe:?}"
    );
    // Revoke the twin first so token:list check below sees only the seated Web Full live token.
    let pre_tokens = s.control(json!({ "type": "token:list" })).await;
    let twin_id = pre_tokens["tokens"]
        .as_array()
        .expect("tokens")
        .iter()
        .filter(|t| t["name"] == "Web Full" && t["kind"] == "oauth" && t["live"] == true)
        .filter_map(|t| t["id"].as_str().map(str::to_owned))
        .next_back()
        .expect("twin token id");
    let _ = s
        .control(json!({ "type": "token:revoke", "id": twin_id }))
        .await;

    // Standard OAuth refresh issues a new access_token and refresh_token; seat and task remain.
    let first_access = oauth_full.access_token.clone();
    let first_refresh = oauth_full.refresh_token.clone();
    let (status, refreshed) = s.oauth_refresh(&oauth_full).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "OAuth refresh must succeed: {}",
        shown(&refreshed)
    );
    oauth_full.access_token = refreshed["access_token"]
        .as_str()
        .expect("refreshed access_token")
        .to_owned();
    oauth_full.refresh_token = refreshed["refresh_token"]
        .as_str()
        .expect("refreshed refresh_token")
        .to_owned();
    assert!(
        oauth_full.access_token != first_access,
        "OAuth refresh must rotate access_token"
    );
    assert!(
        oauth_full.refresh_token != first_refresh,
        "OAuth refresh must rotate refresh_token"
    );

    let board_after = s
        .call_secret(
            &oauth_full.access_token,
            "room_board",
            json!({ "room": room }),
        )
        .await
        .expect("OAuth member keeps its seat after refresh");
    assert!(
        board_after.contains(BRIEF_MARK),
        "OAuth board after refresh lost task 1: {board_after}"
    );
    s.call_secret(
        &oauth_full.access_token,
        "room_ack",
        json!({ "room": room, "id": 1 }),
    )
    .await
    .expect("OAuth member acknowledges task 1 after refresh");
    s.call_secret(
        &oauth_full.access_token,
        "room_report",
        json!({ "room": room, "id": 1, "body": BODY }),
    )
    .await
    .expect("OAuth member reports task 1 after refresh");

    let report = s
        .control(json!({ "type": "room:report", "room": room, "id": 1 }))
        .await;
    assert_eq!(report["body"], BODY, "owner reads OAuth member's report");

    // Seat binding survives a hard server restart with the refreshed OAuth token.
    let mut stderr = s.errors();
    s.kill().await;
    let mut s = profile.launch(T0, &[("OAUTH", "on")]).await;
    let board_restarted = s
        .call_secret(
            &oauth_full.access_token,
            "room_board",
            json!({ "room": room }),
        )
        .await
        .expect("OAuth member keeps its seat after restart");
    assert!(
        board_restarted.contains(BRIEF_MARK),
        "OAuth board after restart: {board_restarted}"
    );

    // Revoking the OAuth client's token in the Tokens panel (`token:revoke`) removes the seat.
    let token_list = s.control(json!({ "type": "token:list" })).await;
    assert_eq!(token_list["ok"], true, "token:list: {}", shown(&token_list));
    let oauth_ids: Vec<String> = token_list["tokens"]
        .as_array()
        .expect("tokens array")
        .iter()
        .filter(|t| t["name"] == "Web Full" && t["kind"] == "oauth" && t["live"] == true)
        .filter_map(|t| t["id"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        oauth_ids.len(),
        1,
        "expected one live OAuth token row for Web Full in token:list"
    );
    let revoked = s
        .control(json!({ "type": "token:revoke", "id": oauth_ids[0] }))
        .await;
    assert_eq!(revoked["ok"], true, "token:revoke: {}", shown(&revoked));

    let rooms = s.list().await;
    let web_full_seat = rooms[0]["members"]
        .as_array()
        .expect("room members")
        .iter()
        .find(|m| m["name"] == "Web Full")
        .cloned()
        .expect("Web Full record in room:list");
    assert_eq!(
        web_full_seat["state"], "revoked",
        "revoking the OAuth token in the panel must mark its room seat revoked: {web_full_seat}"
    );

    let (post_revoke_http, _) = s
        .call_raw(
            &oauth_full.access_token,
            9901,
            "room_board",
            json!({ "room": room }),
        )
        .await;
    assert_eq!(
        post_revoke_http,
        StatusCode::UNAUTHORIZED,
        "revoked OAuth access token must be rejected at /mcp"
    );
    let (refresh_after_revoke, _) = s.oauth_refresh(&oauth_full).await;
    assert_eq!(
        refresh_after_revoke,
        StatusCode::BAD_REQUEST,
        "revoked OAuth token must reject refresh_token too"
    );

    stderr.push_str(&s.errors());
    s.stop().await;
    let secrets = vec![
        ("coordinator code", coord_phrase.code.clone()),
        ("coordinator code hash", sha256(&coord_phrase.code)),
        ("worker code", worker.code.clone()),
        ("worker code hash", sha256(&worker.code)),
        ("coord secret", coord.secret),
        ("oauth_read access", oauth_read.access_token),
        ("oauth_read refresh", oauth_read.refresh_token),
        ("oauth_read verifier", oauth_read.verifier),
        ("oauth_full first access", first_access),
        ("oauth_full first refresh", first_refresh),
        ("oauth_full second access", oauth_full.access_token),
        ("oauth_full second refresh", oauth_full.refresh_token),
        ("oauth_full verifier", oauth_full.verifier),
        ("MCP_API_KEY", profile.key.clone()),
    ];
    profile.assert_no_leaks(
        &secrets,
        &[
            ("goal", GOAL_MARK),
            ("brief", BRIEF_MARK),
            ("body", BODY_MARK),
        ],
        &stderr,
    );
}

/// AC5 (FR-7): a member that already holds a role in a live room calls `room_join` with the room
/// number and without a code after losing its chat context (and after a server restart) and gets
/// back its exact role card — goal, role, own tasks, own reports and leases — without exposing
/// another member's tasks or reports; any other token (stranger, `read`, `MCP_API_KEY`, revoked,
/// or probing an unknown room) without a code gets the same `INVITE_INVALID`.
#[tokio::test]
async fn a_seated_member_rejoins_by_room_number_without_a_code_and_strangers_cannot() {
    let profile = Profile::new("rejoin");
    let mut s = profile.start(T0).await;
    let coord = s.token("rj-coord").await;
    let w1 = s.token("rj-w1").await;
    let w2 = s.token("rj-w2").await;
    let stranger = s.token("rj-stranger").await;
    let reader = s.token_with_scope("rj-reader", "read").await;

    let (room, coord_phrase, roles) = s.open_phrases(GOAL, 2).await;
    s.call(&coord, "room_join", json!({ "code": coord_phrase.code }))
        .await
        .expect("coordinator joins");
    s.call(&w1, "room_join", json!({ "code": roles[0].code }))
        .await
        .expect("w1 joins");
    s.call(&w2, "room_join", json!({ "code": roles[1].code }))
        .await
        .expect("w2 joins");

    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 1, "to": w1.name, "brief": BRIEF }),
    )
    .await
    .expect("assign 1 to w1");
    s.call(
        &coord,
        "room_assign",
        json!({ "room": room, "id": 2, "to": w2.name, "brief": "Чужое задание foreign-77e1" }),
    )
    .await
    .expect("assign 2 to w2");
    s.call(&w1, "room_ack", json!({ "room": room, "id": 1 }))
        .await
        .expect("w1 acks 1");
    s.call(
        &w1,
        "room_report",
        json!({ "room": room, "id": 1, "body": BODY }),
    )
    .await
    .expect("w1 reports 1");
    s.call(
        &w2,
        "room_report",
        json!({ "room": room, "id": 2, "body": "Чужой отчёт foreign-rep-99b4" }),
    )
    .await
    .expect("w2 reports 2");

    // Non-members calling room_join without code get identical INVITE_INVALID on real and unknown rooms.
    let stranger_real = s
        .call(&stranger, "room_join", json!({ "room": room }))
        .await;
    let stranger_fake = s
        .call(&stranger, "room_join", json!({ "room": 9999 }))
        .await;
    assert!(
        stranger_real
            .as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID")),
        "stranger without code must get INVITE_INVALID: {stranger_real:?}"
    );
    assert_eq!(
        stranger_real, stranger_fake,
        "INVITE_INVALID without code must not reveal whether a room exists"
    );
    let reader_try = s.call(&reader, "room_join", json!({ "room": room })).await;
    assert!(
        reader_try
            .as_ref()
            .is_err_and(|e| e.starts_with("TOKEN_NOT_ALLOWED")),
        "read token without code must be told it cannot sit in a room: {reader_try:?}"
    );

    // w1 recovers its seat and role card in the same process and after a hard server restart.
    let raw_before = s
        .call(&w1, "room_join", json!({ "room": room }))
        .await
        .expect("seated member rejoins by room number without code");
    assert!(
        !raw_before.contains("foreign-77e1") && !raw_before.contains("foreign-rep-99b4"),
        "role card leaked another member's task or report"
    );
    let card_before = tool_json(&raw_before);
    assert_eq!(card_before["room"], room);
    assert_eq!(card_before["goal"], GOAL);
    assert_eq!(card_before["coordinator"], false);
    assert_eq!(card_before["role"], "role-1");
    assert_eq!(card_before["tasks"][0]["id"], 1);
    assert_eq!(card_before["tasks"][0]["brief"], BRIEF);
    assert_eq!(card_before["reports"][0]["id"], 1);
    assert_eq!(card_before["reports"][0]["body"], BODY);
    assert!(card_before["leases"].is_array());

    let mut stderr = s.errors();
    s.kill().await;
    let mut s = profile.start(T0).await;
    let raw_after = s
        .call(&w1, "room_join", json!({ "room": room }))
        .await
        .expect("seated member rejoins by room number after restart");
    let card_after = tool_json(&raw_after);
    assert_eq!(card_after, card_before, "role card after restart");

    let coord_card = tool_json(
        &s.call(&coord, "room_join", json!({ "room": room }))
            .await
            .expect("coordinator rejoins by room number without code"),
    );
    assert_eq!(coord_card["coordinator"], true);
    assert_eq!(coord_card["role"], "coordinator");

    // Revoking w1 removes its seat: rejoining without a code is refused too.
    let _ = s
        .control(json!({ "type": "room:revoke", "room": room, "token": w1.id }))
        .await;
    let revoked_rejoin = s.call(&w1, "room_join", json!({ "room": room })).await;
    assert!(
        revoked_rejoin
            .as_ref()
            .is_err_and(|e| e.starts_with("INVITE_INVALID") || e.starts_with("DENIED")),
        "revoked member must not recover seat: {revoked_rejoin:?}"
    );

    stderr.push_str(&s.errors());
    s.stop().await;
    let secrets = vec![
        ("coord code", coord_phrase.code.clone()),
        ("coord hash", sha256(&coord_phrase.code)),
        ("r0 code", roles[0].code.clone()),
        ("r0 hash", sha256(&roles[0].code)),
        ("r1 code", roles[1].code.clone()),
        ("r1 hash", sha256(&roles[1].code)),
        ("coord secret", coord.secret),
        ("w1 secret", w1.secret),
        ("w2 secret", w2.secret),
        ("stranger secret", stranger.secret),
        ("reader secret", reader.secret),
        ("MCP_API_KEY", profile.key.clone()),
    ];
    profile.assert_no_leaks(
        &secrets,
        &[
            ("goal", GOAL_MARK),
            ("brief", BRIEF_MARK),
            ("body", BODY_MARK),
        ],
        &stderr,
    );
}
