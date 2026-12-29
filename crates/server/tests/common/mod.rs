//! The rig shared by the swarm tests: a throwaway profile, the server as a child process, the
//! control pipe and the MCP calls of named tokens.
#![allow(dead_code)]
pub mod provider;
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

pub const T0: u64 = 1_800_000_000_000;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).expect("randomness");
    hex(&bytes)
}

pub fn sha256(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

pub fn shown(value: &Value) -> Value {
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
pub fn split_next<'a>(
    text: &'a str,
    label: &str,
    forbidden: &[(&str, &str)],
) -> (&'a str, &'a str) {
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

pub fn parse_room_answer<'a>(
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
pub struct Agent {
    pub id: String,
    pub name: String,
    pub secret: String,
}

pub struct Profile {
    pub base: PathBuf,
    pub root: PathBuf,
    pub appdata: PathBuf,
    pub clock: PathBuf,
    pub key: String,
}

impl Profile {
    pub fn new(name: &str) -> Self {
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

    pub fn rooms(&self) -> PathBuf {
        self.appdata.join("MCP Terminal Data").join("rooms")
    }

    pub fn set_clock(&self, now_ms: u64) {
        let next = self.base.join("clock.next");
        std::fs::write(&next, now_ms.to_string()).expect("the clock file");
        std::fs::rename(&next, &self.clock).expect("the clock file");
    }

    pub fn kept(&self) -> Vec<(PathBuf, String)> {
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

    pub fn audit_text(&self) -> String {
        std::fs::read_to_string(self.base.join("audit.log")).unwrap_or_default()
    }

    pub fn audited(&self, action: &str) -> bool {
        self.audit_text()
            .contains(&format!("\"action\":\"{action}\""))
    }

    pub fn assert_no_leaks(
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

    pub async fn launch(&self, now_ms: u64, settings: &[(&str, &str)], omit_swarm: bool) -> Server {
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
            .env("USERPROFILE", self.base.join("home"))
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
            .timeout(Duration::from_secs(90))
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

pub struct Server {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub frames: mpsc::UnboundedReceiver<Value>,
    pub errors: Arc<Mutex<String>>,
    pub port: u16,
    pub http: reqwest::Client,
    pub seq: u64,
}

impl Server {
    pub fn errors(&self) -> String {
        self.errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub async fn answer(&mut self, kind: &str, request: Option<&str>) -> Value {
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

    pub async fn control(&mut self, mut frame: Value) -> Value {
        self.seq += 1;
        let id = format!("t{}", self.seq);
        frame["request_id"] = json!(id);
        let kind = match frame["type"].as_str() {
            Some(kind) if kind.starts_with("token:") => "token:result",
            Some(kind) if kind.starts_with("history:") => "history:result",
            Some(kind) if kind.starts_with("provider:") => "provider:result",
            _ => "room:result",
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

    pub async fn token(&mut self, name: &str) -> Agent {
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

    pub async fn open_phrases(&mut self, goal: &str, roles: usize) -> (u64, String, Vec<String>) {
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

    pub async fn rpc_raw(&self, secret: &str, seq: u64, method: &str, params: Value) -> String {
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
            .unwrap_or_else(|e| {
                panic!(
                    "{method}: no answer, timeout: {}, connect: {}: {e:?}",
                    e.is_timeout(),
                    e.is_connect()
                )
            });
        let status = response.status();
        let bytes = response.bytes().await.unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(status.is_success(), "{method}: HTTP {status}");
        text
    }

    pub async fn tools_list_raw(&mut self, secret: &str) -> String {
        self.seq += 1;
        let text = self
            .rpc_raw(secret, self.seq, "tools/list", json!({}))
            .await;
        let frame: Value = serde_json::from_str(&text).expect("tools/list JSON");
        assert!(frame.get("error").is_none(), "tools/list error");
        frame["result"]["tools"].to_string()
    }

    pub fn call_task(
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
                .unwrap_or_else(|e| {
                    panic!(
                        "{tool}: no answer, timeout: {}, connect: {}: {e:?}",
                        e.is_timeout(),
                        e.is_connect()
                    )
                });
            let status = response.status();
            let bytes = response.bytes().await.unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if !status.is_success() {
                return Err(format!("HTTP {status}"));
            }
            decode_tool(tool, &text)
        })
    }

    pub async fn call(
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

    pub async fn stop(mut self) {
        drop(self.stdin.take());
        let ended = timeout(Duration::from_secs(20), self.child.wait()).await;
        assert!(
            ended.is_ok(),
            "the server did not stop when its control pipe closed"
        );
    }
}

pub fn decode_tool(tool: &str, text: &str) -> Result<String, String> {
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
