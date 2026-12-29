//! Starts the server as a separate process, follows what it prints and stops it, as
//! the manager of the first window did (SPEC-012 FR-3, FR-5). Plain threads: no runtime is needed
//! to own one child.

use crate::config::{self, Config, Profile};
use crate::lines::{LineBuffer, Utf8Stream};
use crate::output::{self, CONTROL_PREFIX, Event, Line, LogEntry};
use crate::{js, winpath};
use serde_json::{Map, Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

const GRACE: Duration = Duration::from_secs(3);
const AFTER_FORCE: Duration = Duration::from_secs(5);
const BEFORE_RESTART: Duration = Duration::from_millis(1200);

/// Receives what the window shows. Called from the manager's threads, sometimes while the manager
/// holds its state, so an implementation only passes the value on and never calls the manager back.
pub trait Sink: Send + Sync {
    fn status(&self, status: &Value);
    fn log(&self, entry: &LogEntry);
    fn snapshot(&self, snapshot: &Value);
    /// SPEC-013: `approval:request` or `approval:closed` for the card in the window.
    fn approval(&self, _frame: &Value) {}
    /// SPEC-014: `history:result` for the history panel in the window.
    fn history(&self, _frame: &Value) {}
}

/// Which server is started.
#[derive(Clone, Debug)]
pub enum Engine {
    /// The TS server: `node <project>\dist\index.js`. The default until R5.
    Node { node: PathBuf, project: String },
    /// The Rust server, by explicit choice.
    Native { program: PathBuf },
}

impl Engine {
    fn launch(&self) -> Result<(PathBuf, Vec<String>), String> {
        match self {
            Engine::Node { node, project } => {
                let script = winpath::join(&winpath::join(project, "dist"), "index.js");
                if std::fs::metadata(&script).is_err() {
                    return Err(format!(
                        "Server entrypoint not found at {script}. Run 'npm run build' first."
                    ));
                }
                Ok((node.clone(), vec![script]))
            }
            Engine::Native { program } => {
                if std::fs::metadata(program).is_err() {
                    return Err(format!(
                        "Server program not found at {}.",
                        program.display()
                    ));
                }
                Ok((program.clone(), Vec::new()))
            }
        }
    }
}

/// The answer of start, stop, restart and save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub success: bool,
    pub error: Option<String>,
}

impl Outcome {
    fn ok() -> Self {
        Self {
            success: true,
            error: None,
        }
    }

    fn failed(error: impl Into<String>) -> Self {
        Self {
            success: false,
            error: Some(error.into()),
        }
    }

    pub fn to_json(&self) -> Value {
        match &self.error {
            Some(error) => json!({ "success": self.success, "error": error }),
            None => json!({ "success": self.success }),
        }
    }
}

struct Status {
    state: &'static str,
    port: Value,
    host: String,
    tunnel_provider: String,
    tunnel_state: String,
    tunnel_url: Option<String>,
    tunnel_error: Option<String>,
    ngrok_enabled: bool,
    ngrok_domain: Option<String>,
    ngrok_url: Option<String>,
    api_key: String,
    full_access: bool,
    files_root: String,
    error: Option<String>,
}

impl Status {
    /// The status as the window receives it: absent fields are left out, as the window expects them.
    fn to_json(&self) -> Value {
        let mut status = json!({
            "state": self.state,
            "port": self.port,
            "host": self.host,
            "tunnelProvider": self.tunnel_provider,
            "tunnelState": self.tunnel_state,
            "ngrokEnabled": self.ngrok_enabled,
            "apiKey": self.api_key,
            "fullAccess": self.full_access,
            "filesRoot": self.files_root,
        });
        let optional = [
            ("tunnelUrl", &self.tunnel_url),
            ("tunnelError", &self.tunnel_error),
            ("ngrokDomain", &self.ngrok_domain),
            ("ngrokUrl", &self.ngrok_url),
            ("error", &self.error),
        ];
        for (key, value) in optional {
            if let Some(value) = value {
                status[key] = json!(value);
            }
        }
        status
    }

    fn clear_tunnel(&mut self) {
        self.ngrok_url = None;
        self.tunnel_url = None;
        self.tunnel_error = None;
        self.tunnel_state = "disabled".to_owned();
    }
}

/// The child the manager owns now. `generation` tells it from the one before and the one after.
struct Running {
    generation: u64,
    pid: u32,
    stdin: Option<ChildStdin>,
}

impl Running {
    /// Writes one command. A closed pipe is never written to twice.
    fn send(&mut self, command: &Value) -> bool {
        let Some(pipe) = self.stdin.as_mut() else {
            return false;
        };
        let sent = pipe
            .write_all(format!("{command}\n").as_bytes())
            .and_then(|()| pipe.flush())
            .is_ok();
        if !sent {
            self.stdin = None;
        }
        sent
    }
}

struct State {
    status: Status,
    monitoring: bool,
    /// SPEC-013: the calls of a child that wait for the owner, with that child's generation.
    approvals: Vec<(String, u64)>,
    child: Option<Running>,
    generation: u64,
}

struct Inner {
    engine: Engine,
    folder: String,
    profile: Profile,
    sink: Box<dyn Sink>,
    state: Mutex<State>,
    closed: Condvar,
    /// Held by a start from its first check to the spawned child: two starts never make two children.
    starting: Mutex<()>,
    /// Held while a process is killed by its number and while the handle that reserves that number
    /// is released, so that the number cannot pass to another process in between.
    killing: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic in a thread that held the lock leaves the data as it was written; it is still the truth.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Owns the server process. Cheap to clone: every clone is the same manager.
#[derive(Clone)]
pub struct Manager {
    inner: Arc<Inner>,
}

impl Manager {
    /// `folder` holds `.env` and is the working folder of the server.
    pub fn new(
        engine: Engine,
        folder: impl Into<String>,
        profile: Profile,
        sink: Box<dyn Sink>,
    ) -> Self {
        let folder = folder.into();
        let status = Status {
            state: "offline",
            port: json!(profile.port),
            host: "127.0.0.1".to_owned(),
            tunnel_provider: "none".to_owned(),
            tunnel_state: "disabled".to_owned(),
            tunnel_url: None,
            tunnel_error: None,
            ngrok_enabled: false,
            ngrok_domain: None,
            ngrok_url: None,
            api_key: String::new(),
            full_access: false,
            files_root: "./workspace".to_owned(),
            error: None,
        };
        let state = State {
            status,
            monitoring: true,
            approvals: Vec::new(),
            child: None,
            generation: 0,
        };
        let inner = Arc::new(Inner {
            engine,
            folder,
            profile,
            sink,
            state: Mutex::new(state),
            closed: Condvar::new(),
            starting: Mutex::new(()),
            killing: Mutex::new(()),
        });
        {
            let mut state = lock(&inner.state);
            if config::ensure_env(&inner.folder, profile).is_err()
                || inner.reload(&mut state).is_err()
            {
                inner.fail(&mut state, "Unable to load local configuration. Check the .env file and folder permissions.");
            }
        }
        Self { inner }
    }

    pub fn status(&self) -> Value {
        lock(&self.inner.state).status.to_json()
    }

    /// Puts a line of the shell itself into the window's log.
    /// SPEC-015, third slice: the secrets of `.env` sealed with DPAPI, on the owner's request.
    pub fn seal_secrets(&self) -> String {
        match config::seal_secrets(&self.inner.folder) {
            Ok(0) => "No plain secrets in .env to seal".to_owned(),
            Ok(n) => format!(
                "{n} secrets of .env sealed with DPAPI for this Windows user. The copy .env.bak-... keeps them in plain text: delete it once the server starts"
            ),
            Err(error) => format!("Secrets were not sealed: {error}"),
        }
    }
    pub fn note(&self, message: impl Into<String>) {
        self.inner.log(message, "info");
    }

    pub fn env_path(&self) -> String {
        config::env_path(&self.inner.folder)
    }

    pub fn config(&self) -> Result<Config, String> {
        config::read(&self.inner.folder, self.inner.profile)
    }

    /// Checks and writes the settings. A running server keeps its values until it is restarted.
    pub fn save_config(&self, change: &Map<String, Value>) -> Outcome {
        let inner = &self.inner;
        let saved = config::save(&inner.folder, inner.profile, change)
            .and_then(|()| inner.reload(&mut lock(&inner.state)));
        match saved {
            Ok(()) => {
                inner.log(
                    format!("Configuration updated and saved to {}", self.env_path()),
                    "info",
                );
                Outcome::ok()
            }
            Err(error) => {
                inner.log(format!("Failed to save .env: {error}"), "error");
                Outcome::failed(error)
            }
        }
    }

    /// Turns the sampling of the monitor on or off, now and for every later start.
    pub fn set_monitoring(&self, enabled: bool) {
        let mut state = lock(&self.inner.state);
        state.monitoring = enabled;
        if let Some(child) = state.child.as_mut() {
            child.send(&json!({ "type": "monitor:set", "enabled": enabled }));
        }
    }

    /// SPEC-013: the owner's answer to a waiting call of the running child. False when no such
    /// call waits, or the answer could not be written.
    pub fn answer(&self, id: &str, allow: bool) -> bool {
        let mut state = lock(&self.inner.state);
        let current = state.child.as_ref().map(|child| child.generation);
        let Some(at) = state
            .approvals
            .iter()
            .position(|(waiting, generation)| waiting == id && Some(*generation) == current)
        else {
            return false;
        };
        state.approvals.remove(at);
        let decision = if allow { "allow" } else { "deny" };
        state.child.as_mut().is_some_and(|child| {
            child.send(&json!({ "type": "approval:response", "id": id, "decision": decision }))
        })
    }

    /// SPEC-014: one `history:*` command of the window for the running child. Only the known commands
    /// and their fields go through. False when no child runs or it could not be written.
    pub fn history(&self, frame: &Value) -> bool {
        let Some(command) = Self::history_frame(frame) else {
            return false;
        };
        let mut state = lock(&self.inner.state);
        state
            .child
            .as_mut()
            .is_some_and(|child| child.send(&command))
    }

    /// What of a window command reaches the server: only the known commands and fields, text as text,
    /// numbers as numbers. `None` for a command that is not known.
    pub fn history_frame(frame: &Value) -> Option<Value> {
        let kind = frame["type"].as_str().unwrap_or_default();
        if ![
            "history:list",
            "history:rollback",
            "history:rollback_session",
            "history:diff",
            "token:create",
            "token:list",
            "token:revoke",
            "room:list",
            "room:open",
            "room:invite",
            "room:report",
            "room:accept",
            "room:revoke",
            "room:handoff",
            "room:cancel",
            "room:close",
            "room:say",
            "room:feed",
            "room:roles",
            "room:role",
            "room:seat",
            "room:step",
            "room:limits",
            "room:worker_stop",
            "room:advisor",
            "room:advisor_mode",
            "room:grant",
            "room:grant_decline",
            "room:grant_revoke",
            "provider:list",
            "provider:set",
            "provider:remove",
            "provider:limits",
        ]
        .contains(&kind)
        {
            return None;
        }
        let mut command =
            json!({ "type": kind, "request_id": frame["request_id"].as_str().unwrap_or_default() });
        for key in [
            "id",
            "session",
            "name",
            "scope",
            "goal",
            "coordinator",
            "token",
            "role",
            "to",
            "brief",
            "excerpt",
            "lang",
            "path",
            "text",
            "prompt",
            "key",
            "service",
            "model",
            "folder",
            "base_url",
            "mode",
            "access",
        ] {
            if let Some(text) = frame[key].as_str() {
                command[key] = json!(text);
            }
        }
        if let Some(limit) = frame["limit"].as_u64() {
            command["limit"] = json!(limit.min(500));
        }
        // SPEC-022 FR-3: the limits of a room. A missing limit is no limit, so a wrong one is passed on
        // for the server to refuse, or stops here, and is never dropped in silence.
        if kind == "room:limits" {
            for key in [
                "calls",
                "tokens",
                "steps",
                "worker_calls",
                "worker_tokens",
                "worker_steps",
                "workers",
            ] {
                match &frame[key] {
                    Value::Null => {}
                    Value::Number(number) => command[key] = json!(number),
                    _ => return None,
                }
            }
        }
        // SPEC-021: room and task numbers; a room command's `id` is a task number.
        if let Some(review) = frame["review"].as_bool() {
            command["review"] = json!(review);
        }
        // SPEC-021-rooms-3: one shared code for the members, and the names of the roles (text only, seven at most).
        if let Some(shared) = frame["shared"].as_bool() {
            command["shared"] = json!(shared);
        }
        if let Some(auto) = frame["auto_accept"].as_bool() {
            command["auto_accept"] = json!(auto);
        }
        if let Some(names) = frame["roles"].as_array() {
            let names: Vec<&str> = names.iter().filter_map(Value::as_str).take(7).collect();
            command["roles"] = json!(names);
        }
        // SPEC-021-rooms-4: the check commands of the owner (text only, five at most).
        if let Some(checks) = frame["checks"].as_array() {
            let checks: Vec<&str> = checks.iter().filter_map(Value::as_str).take(5).collect();
            command["checks"] = json!(checks);
        }
        for key in [
            "limit_per_min",
            "expires_in_days",
            "room",
            "roles",
            "seats",
            "source",
            "next",
            "id",
            "after",
            "worker",
            "proposal",
            "steps",
            "rpm",
            "rph",
            "answers_per_hour",
        ] {
            if let Some(number) = frame[key].as_u64() {
                command[key] = json!(number);
            }
        }
        // SPEC-022: the grant of a worker and the providers. A list is a list of what it should hold;
        // the server refuses what is left.
        if kind.starts_with("provider:") || kind.starts_with("room:grant") || kind == "room:advisor" {
            if let Some(grant) = frame["grant"].as_bool() {
                command["grant"] = json!(grant);
            }
            if let Some(browser) = frame["browser"].as_bool() {
                command["browser"] = json!(browser);
            }
            if let Some(list) = frame["commands"].as_array() {
                let list: Vec<&str> = list.iter().filter_map(Value::as_str).take(50).collect();
                command["commands"] = json!(list);
            }
            if let Some(rows) = frame["models"].as_array() {
                let rows: Vec<Value> = rows.iter().take(32).filter_map(Self::model_row).collect();
                command["models"] = json!(rows);
            }
        }
        Some(command)
    }

    /// One model of a provider: a name, or a name with its kinds and the flag of tools.
    fn model_row(row: &Value) -> Option<Value> {
        if let Some(name) = row.as_str() {
            return Some(json!(name));
        }
        let mut out = json!({ "name": row["name"].as_str()? });
        if let Some(kinds) = row["kinds"].as_array() {
            let kinds: Vec<&str> = kinds.iter().filter_map(Value::as_str).collect();
            out["kinds"] = json!(kinds);
        }
        if let Some(tools) = row["tools"].as_bool() {
            out["tools"] = json!(tools);
        }
        Some(out)
    }

    /// Starts the server unless it is there already. Only `server:ready` makes it "running".
    pub fn start(&self) -> Outcome {
        let inner = &self.inner;
        let _starting = lock(&inner.starting);
        {
            let mut state = lock(&inner.state);
            if state.child.is_some() {
                return Outcome::ok();
            }
            if inner.reload(&mut state).is_err() {
                let error = "Unable to load server configuration. Check the local .env file and provider name.";
                inner.fail(&mut state, error);
                return Outcome::failed(error);
            }
            let status = &mut state.status;
            status.state = "starting";
            status.error = None;
            status.clear_tunnel();
            if status.tunnel_provider != "none" {
                status.tunnel_state = "starting".to_owned();
            }
            inner.sink.status(&status.to_json());
        }
        inner.log("Starting MCP Terminal Server...", "info");
        let (program, arguments) = match inner.engine.launch() {
            Ok(launch) => launch,
            Err(error) => {
                inner.fail(&mut lock(&inner.state), &error);
                inner.log(error.clone(), "error");
                return Outcome::failed(error);
            }
        };
        match Inner::spawn(inner, &program, &arguments) {
            Ok(()) => Outcome::ok(),
            Err(error) => {
                {
                    let mut state = lock(&inner.state);
                    state.status.clear_tunnel();
                    inner.fail(&mut state, &error);
                }
                inner.log(format!("Failed to spawn server process: {error}"), "error");
                Outcome::failed(error)
            }
        }
    }

    /// Asks the server to stop; after three seconds ends its whole process tree.
    pub fn stop(&self) -> Outcome {
        let inner = &self.inner;
        // A start that is under way finishes first.
        drop(lock(&inner.starting));
        let (generation, pid, asked) = {
            let mut state = lock(&inner.state);
            let Some(child) = state.child.as_mut() else {
                inner.offline(&mut state);
                return Outcome::ok();
            };
            inner.log("Stopping MCP server process gracefully...", "info");
            (
                child.generation,
                child.pid,
                child.send(&json!({ "type": "shutdown" })),
            )
        };
        if !(asked && inner.wait_closed(generation, GRACE)) {
            if asked {
                inner.log("Graceful stop timed out, forcing termination...", "warn");
            }
            inner.end_tree(generation, pid);
            inner.wait_closed(generation, AFTER_FORCE);
        }
        let mut state = lock(&inner.state);
        if state
            .child
            .as_ref()
            .is_some_and(|child| child.generation == generation)
        {
            state.child = None;
        }
        inner.offline(&mut state);
        Outcome::ok()
    }

    /// Stop, a pause for the system to release the port, start.
    pub fn restart(&self) -> Outcome {
        self.stop();
        thread::sleep(BEFORE_RESTART);
        self.start()
    }
}

impl Inner {
    fn log(&self, message: impl Into<String>, kind: &'static str) {
        self.sink.log(&LogEntry::new(message, kind, None, None));
    }

    fn fail(&self, state: &mut State, error: &str) {
        state.status.state = "error";
        state.status.error = Some(error.to_owned());
        self.sink.status(&state.status.to_json());
    }

    fn offline(&self, state: &mut State) {
        state.status.state = "offline";
        state.status.clear_tunnel();
        self.sink.status(&state.status.to_json());
    }

    /// Reads the settings into the status. The values of a running server stay until it is restarted.
    fn reload(&self, state: &mut State) -> Result<(), String> {
        let config = config::read(&self.folder, self.profile)?;
        if state.child.is_some() {
            return Ok(());
        }
        let value = |key: &str| config.get(key).cloned().unwrap_or_default();
        let or = |value: String, fallback: &str| {
            if value.is_empty() {
                fallback.to_owned()
            } else {
                value
            }
        };
        let status = &mut state.status;
        status.tunnel_provider = value("TUNNEL_PROVIDER");
        status.clear_tunnel();
        status.port = js::number(
            js::parse_int(&value("PORT"))
                .filter(|port| *port != 0.0)
                .unwrap_or(f64::from(self.profile.port)),
        );
        status.host = or(value("HOST"), "127.0.0.1");
        status.api_key = value("MCP_API_KEY");
        status.full_access = value("FULL_ACCESS") == "true";
        status.files_root = or(
            value("FILES_ROOT"),
            &winpath::join(&self.folder, "workspace"),
        );
        status.ngrok_enabled = status.tunnel_provider == "ngrok";
        status.ngrok_domain = Some(value("NGROK_DOMAIN")).filter(|domain| !domain.is_empty());
        self.sink.status(&status.to_json());
        Ok(())
    }

    fn spawn(inner: &Arc<Inner>, program: &Path, arguments: &[String]) -> Result<(), String> {
        let config = config::read(&inner.folder, inner.profile)?;
        let mut command = Command::new(program);
        command
            .args(arguments)
            .current_dir(&inner.folder)
            // The settings of the window win over what the environment inherited from another server.
            .envs(&config)
            .env("NGROK_TOKEN", "")
            .env("DOTENV_PATH", config::env_path(&inner.folder))
            .env("MCP_CONTROL", "stdio")
            .env("FORCE_COLOR", "1")
            // Electron-based programs (an editor's terminal, for one) set this for their own children; the server is plain Node.
            .env_remove("ELECTRON_RUN_AS_NODE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_window(&mut command);
        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let generation = {
            let mut state = lock(&inner.state);
            state.generation += 1;
            let mut running = Running {
                generation: state.generation,
                pid: child.id(),
                stdin,
            };
            // The first command is always the current setting of the monitor.
            running.send(&json!({ "type": "monitor:set", "enabled": state.monitoring }));
            state.child = Some(running);
            state.generation
        };
        let reader = Arc::clone(inner);
        let out = thread::spawn(move || {
            if let Some(pipe) = stdout {
                pump(pipe, Some(CONTROL_PREFIX), &mut |text| reader.stdout(text));
            }
        });
        let reader = Arc::clone(inner);
        let err = thread::spawn(move || {
            if let Some(pipe) = stderr {
                pump(pipe, None, &mut |text| {
                    if let Some(entry) = output::stderr_entry(text) {
                        reader.sink.log(&entry);
                    }
                });
            }
        });
        let owner = Arc::clone(inner);
        thread::spawn(move || {
            // Everything the server printed is passed on before its end is announced.
            let _ = out.join();
            let _ = err.join();
            let code = child.wait().ok().and_then(|status| status.code());
            owner.exited(generation, code);
            let _killing = lock(&owner.killing);
            drop(child);
        });
        Ok(())
    }

    fn stdout(&self, text: &str) {
        output::sort(text, |line| match line {
            Line::Log(entry) => self.sink.log(&entry),
            Line::Control(frame) => {
                if let Some(event) = output::event(frame) {
                    self.apply(event);
                }
            }
        });
    }

    fn apply(&self, event: Event) {
        // The sink of the window may call the manager back (the tray asks for the rooms with every snapshot) or wait
        // for a thread that does: an answer and a snapshot are passed on before the state is taken.
        match &event {
            Event::HistoryResult(frame) => {
                self.sink.history(frame);
                return;
            }
            Event::Snapshot(snapshot) => {
                let monitoring = lock(&self.state).monitoring;
                if monitoring {
                    self.sink.snapshot(snapshot);
                }
                return;
            }
            _ => {}
        }
        let mut state = lock(&self.state);
        match event {
            Event::Ready => {
                state.status.state = "running";
                self.sink.status(&state.status.to_json());
            }
            Event::Error(error) => {
                self.fail(&mut state, &error);
                self.log(error, "error");
            }
            Event::Tunnel {
                provider,
                state: tunnel,
                url,
                error,
            } => {
                let status = &mut state.status;
                status.ngrok_url = url.clone().filter(|_| provider == "ngrok");
                status.tunnel_provider = provider;
                status.tunnel_state = tunnel;
                status.tunnel_url = url;
                status.tunnel_error = error;
                self.sink.status(&status.to_json());
            }
            Event::Snapshot(_) => {}
            Event::Approval(frame) => {
                let id = frame["id"].as_str().unwrap_or_default().to_owned();
                if let Some(generation) = state.child.as_ref().map(|child| child.generation)
                    && !state.approvals.iter().any(|(waiting, _)| *waiting == id)
                {
                    state.approvals.push((id, generation));
                    self.sink.approval(&frame);
                }
            }
            Event::HistoryResult(_) => {}
            Event::ApprovalClosed { id, outcome } => {
                state.approvals.retain(|(waiting, _)| *waiting != id);
                self.sink
                    .approval(&json!({ "type": "approval:closed", "id": id, "outcome": outcome }));
            }
        }
    }

    /// The child is gone and its pipes are read to the end.
    fn exited(&self, generation: u64, code: Option<i32>) {
        let mut state = lock(&self.state);
        let current = state
            .child
            .as_ref()
            .is_some_and(|child| child.generation == generation);
        if current {
            state.child = None;
        }
        // SPEC-013: a child that is gone answers nothing; its cards go with it.
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut state.approvals)
            .into_iter()
            .partition(|(_, of)| *of == generation);
        state.approvals = kept;
        for (id, _) in gone {
            self.sink.approval(
                &json!({ "type": "approval:closed", "id": id, "outcome": "unavailable" }),
            );
        }
        // The end of a child that was replaced must not change what is shown about its successor.
        if state.child.is_none() {
            let was_up = matches!(state.status.state, "running" | "starting");
            // An error the server reported itself stays visible after it has exited.
            state.status.state = if state.status.state == "error" || (code != Some(0) && was_up) {
                "error"
            } else {
                "offline"
            };
            state.status.clear_tunnel();
            self.sink.status(&state.status.to_json());
        }
        let shown = code.map_or_else(|| "null".to_owned(), |code| code.to_string());
        self.log(
            format!("MCP Server stopped (exit code: {shown})"),
            if code == Some(0) { "info" } else { "warn" },
        );
        drop(state);
        self.closed.notify_all();
    }

    /// Waits until the child of this generation is gone. False when the time ran out first.
    fn wait_closed(&self, generation: u64, limit: Duration) -> bool {
        let still_here = |state: &mut State| {
            state
                .child
                .as_ref()
                .is_some_and(|child| child.generation == generation)
        };
        let (state, _) = self
            .closed
            .wait_timeout_while(lock(&self.state), limit, still_here)
            .unwrap_or_else(PoisonError::into_inner);
        !state
            .child
            .as_ref()
            .is_some_and(|child| child.generation == generation)
    }

    /// Ends the child and everything it started, by the full path of the system's taskkill.
    fn end_tree(&self, generation: u64, pid: u32) {
        let _killing = lock(&self.killing);
        if !lock(&self.state)
            .child
            .as_ref()
            .is_some_and(|child| child.generation == generation)
        {
            return;
        }
        let Some(taskkill) = system_program("taskkill.exe") else {
            return;
        };
        let mut command = Command::new(taskkill);
        command
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_window(&mut command);
        let _ = command.status();
    }
}

/// A program of Windows by its full path. A bare name would be looked up in the working folder
/// first; nothing is started unless SystemRoot is a full path with a drive letter.
pub fn system_program(name: &str) -> Option<PathBuf> {
    let root = std::env::var("SystemRoot").ok()?;
    let bytes = root.as_bytes();
    let full = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    full.then(|| PathBuf::from(root).join("System32").join(name))
}

#[cfg(windows)]
fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_window(_command: &mut Command) {}

/// Reads a pipe to its end and passes on whole lines.
fn pump(mut pipe: impl Read, framed_prefix: Option<&'static str>, emit: &mut dyn FnMut(&str)) {
    let mut buffer = vec![0u8; 64 * 1024];
    let mut decoder = Utf8Stream::default();
    let mut lines = LineBuffer::new(framed_prefix);
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                let text = decoder.push(&buffer[..count]);
                if !text.is_empty() {
                    lines.push(&text, emit);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let rest = decoder.finish();
    if !rest.is_empty() {
        lines.push(&rest, emit);
    }
    lines.flush(emit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pipe_is_read_to_its_end_in_whole_lines() {
        let mut seen = Vec::new();
        pump("one\ntwo\nlast".as_bytes(), None, &mut |text| {
            seen.push(text.to_owned())
        });
        assert_eq!(seen, ["one\ntwo\n", "last"]);
    }

    #[test]
    fn the_status_leaves_absent_fields_out() {
        let outcome = Outcome::failed("why");
        assert_eq!(
            outcome.to_json(),
            json!({ "success": false, "error": "why" })
        );
        assert_eq!(Outcome::ok().to_json(), json!({ "success": true }));
    }
    /// A live run: the panel never got an answer. The window gave the answer to its main thread and waited, and
    /// that thread waited for the state of the manager, which the reading thread still held. An answer goes to the
    /// sink with the state free.
    #[test]
    fn an_answer_and_a_snapshot_reach_the_sink_with_the_state_free() {
        use std::sync::OnceLock;
        struct Calling {
            manager: Arc<OnceLock<Manager>>,
            reached: Arc<Mutex<Option<bool>>>,
        }
        impl Sink for Calling {
            fn status(&self, _: &Value) {}
            fn log(&self, _: &LogEntry) {}
            fn snapshot(&self, _: &Value) {
                self.call();
            }
            fn history(&self, _: &Value) {
                self.call();
            }
        }
        impl Calling {
            fn call(&self) {
                let manager = self.manager.get().expect("set before the answer").clone();
                let (done, wait) = std::sync::mpsc::channel();
                thread::spawn(move || {
                    manager.status();
                    let _ = done.send(());
                });
                *lock(&self.reached) = Some(wait.recv_timeout(Duration::from_secs(2)).is_ok());
            }
        }
        let folder = std::env::temp_dir().join(format!("mgr-sink-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (cell, reached) = (Arc::new(OnceLock::new()), Arc::new(Mutex::new(None)));
        let sink = Calling {
            manager: Arc::clone(&cell),
            reached: Arc::clone(&reached),
        };
        let manager = Manager::new(
            Engine::Native {
                program: PathBuf::from("none"),
            },
            folder.to_string_lossy().into_owned(),
            Profile { port: 31999 },
            Box::new(sink),
        );
        cell.set(manager.clone()).ok();
        // The tray asks for the rooms from the sink of the monitor too: both calls are passed on with the state free.
        for frame in [
            r#"[CTL] {"type":"room:result","request_id":"r1"}"#,
            r#"[CTL] {"type":"monitor:snapshot","snapshot":{"sampledAt":1,"recentClients":[],"operations":[]}}"#,
        ] {
            *lock(&reached) = None;
            manager.inner.stdout(&format!("{frame}\n"));
            let seen = *lock(&reached);
            assert_eq!(
                seen,
                Some(true),
                "the sink is called with the state of the manager held: {frame}"
            );
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
