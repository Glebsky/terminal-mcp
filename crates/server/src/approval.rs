//! SPEC-013, first slice: a call that changes something waits for the owner's word in the shell.
//!
//! The question goes out on the private control pipe (`approval:request`), the answer comes back on
//! the server's stdin (`approval:response`), which only the parent process can write to. No answer in
//! time, no shell, a cancelled call or a stopping server: the call is refused and nothing is done.
use crate::files::{Files, Noted};
use mcp_terminal_core::{
    FILE_DELETE, FILE_LIST, FILE_MKDIR, FILE_READ, FILE_SEARCH, FILE_STAT, FILE_WRITE, SET_CWD,
    TERMINAL_EXECUTE,
};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// How long the owner has to answer (FR-7).
const WAIT: Duration = Duration::from_secs(60);
/// The longest summary a card shows (FR-4).
const SUMMARY: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    None,
    Low,
    High,
    Critical,
}
impl Risk {
    pub fn as_str(self) -> &'static str {
        match self {
            Risk::None => "none",
            Risk::Low => "low",
            Risk::High => "high",
            Risk::Critical => "critical",
        }
    }
}

/// The risk of one call, from its arguments, before anything is done (FR-2). `exists` tells whether
/// the file a `file_write` names is there already; `None` when the name does not resolve, and then the
/// call is refused by the tool itself, without a card.
pub fn risk(tool: &str, args: Option<&Map<String, Value>>, exists: Option<bool>) -> Risk {
    let flag = |name: &str| {
        args.and_then(|a| a.get(name))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let has = |name: &str| {
        args.and_then(|a| a.get(name))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    };
    match tool {
        FILE_READ | FILE_LIST | FILE_STAT | FILE_SEARCH | SET_CWD | "workspace_get_cwd" => {
            Risk::None
        }
        "browser_list_tabs" | "browser_select_tab" | "browser_get_content" => Risk::None,
        "browser_screenshot" if has("path") => Risk::Low,
        "browser_screenshot" => Risk::None,
        FILE_MKDIR => Risk::Low,
        FILE_WRITE if !flag("append") && exists == Some(false) => Risk::Low,
        // SPEC-016: a copy that makes a new file is low, one that replaces a file high.
        crate::files::FILE_COPY if !flag("overwrite") && exists == Some(false) => Risk::Low,
        FILE_DELETE if flag("recursive") => Risk::Critical,
        TERMINAL_EXECUTE => Risk::Critical,
        // SPEC-016, second slice: a background command is as risky as any command.
        crate::jobs::JOB_START => Risk::Critical,
        crate::jobs::JOB_STOP => Risk::High,
        crate::jobs::JOB_STATUS | crate::jobs::JOB_OUTPUT | crate::files::READ_IMAGE => Risk::None,
        // Every other tool changes files or drives the browser; in doubt, the higher risk.
        _ => Risk::High,
    }
}

/// What the card shows: the arguments that tell what the call will do, masked and bounded (FR-4).
pub fn summary(args: Option<&Map<String, Value>>, mask: impl Fn(&str) -> String) -> String {
    const SHOWN: [&str; 9] = [
        "shell",
        "command",
        "path",
        "source",
        "destination",
        "url",
        "selector",
        "script",
        "endpoint",
    ];
    let mut lines = Vec::new();
    for key in SHOWN {
        match args.and_then(|a| a.get(key)) {
            Some(Value::String(s)) if !s.is_empty() => lines.push(format!("{key}: {s}")),
            Some(Value::Number(n)) => lines.push(format!("{key}: {n}")),
            _ => {}
        }
    }
    let masked = mask(&lines.join("\n"));
    match masked.char_indices().nth(SUMMARY) {
        Some((cut, _)) => format!("{}…", &masked[..cut]),
        None => masked,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Allow,
    Deny,
    Timeout,
    Unavailable,
    Cancel,
    Shutdown,
}
impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Outcome::Allow => "allow",
            Outcome::Deny => "deny",
            Outcome::Timeout => "timeout",
            Outcome::Unavailable => "unavailable",
            Outcome::Cancel => "cancel",
            Outcome::Shutdown => "shutdown",
        }
    }
    fn refusal(self) -> &'static str {
        match self {
            Outcome::Allow => "",
            Outcome::Deny => "Denied by the owner.",
            Outcome::Timeout => "Approval timed out after 60 s.",
            Outcome::Unavailable => "Approval is unavailable: no shell is connected.",
            Outcome::Cancel => "The call was cancelled while waiting for approval.",
            Outcome::Shutdown => "The server is stopping; the call was not run.",
        }
    }
}

struct Inner {
    /// A shell holds the control pipe and has not gone away.
    shell: bool,
    pending: HashMap<String, oneshot::Sender<bool>>,
}

/// The calls that wait for the owner. Clones share them.
#[derive(Clone)]
pub struct Approvals {
    on: bool,
    wait: Duration,
    stop: CancellationToken,
    inner: Arc<Mutex<Inner>>,
    /// Where the questions go; the control pipe in the server, a list in the unit tests.
    emit: Arc<dyn Fn(Value) + Send + Sync>,
}

impl Approvals {
    /// Approvals are off: every call runs as before (FR-1).
    pub fn off() -> Self {
        Self::new(false, false, CancellationToken::new())
    }
    /// `on` from `APPROVALS`; `shell` when the parent holds the control pipe (`MCP_CONTROL=stdio`).
    pub fn new(on: bool, shell: bool, stop: CancellationToken) -> Self {
        Self {
            on,
            wait: wait(),
            stop,
            inner: Arc::new(Mutex::new(Inner {
                shell,
                pending: HashMap::new(),
            })),
            emit: Arc::new(|frame| {
                let _ = crate::control::emit(frame);
            }),
        }
    }
    pub fn enabled(&self) -> bool {
        self.on
    }
    /// The tests of other files read the cards from here instead of the control pipe.
    #[cfg(test)]
    pub fn with_emit(mut self, emit: impl Fn(Value) + Send + Sync + 'static) -> Self {
        self.emit = Arc::new(emit);
        self
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// `approval:response` from the shell. Only a waiting `id` is answered, and only once (FR-6).
    pub fn respond(&self, id: &str, allow: bool) {
        if let Some(waiting) = self.lock().pending.remove(id) {
            let _ = waiting.send(allow);
        }
    }
    /// The control pipe closed: nobody can answer any more (FR-7).
    pub fn shell_gone(&self) {
        let mut inner = self.lock();
        inner.shell = false;
        // Dropping a sender wakes its call with `unavailable`.
        inner.pending.clear();
    }

    /// Ask the owner about one call. `Ok` when it may run; `Err` with the refusal text otherwise.
    #[cfg(test)]
    pub async fn ask(
        &self,
        files: &Files,
        tool: &str,
        risk: Risk,
        summary: String,
        cwd: &str,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        self.ask_with(files, tool, risk, summary, Value::Null, cwd, cancel)
            .await
    }

    /// SPEC-022 FR-17: a card whatever `APPROVALS` says; no shell or no answer is a refusal.
    #[allow(clippy::too_many_arguments)]
    pub async fn ask_always(
        &self,
        files: &Files,
        tool: &str,
        risk: Risk,
        summary: String,
        extra: Value,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        match self
            .card(files, tool, risk, summary, extra, "", cancel, self.wait)
            .await
        {
            Outcome::Allow => Ok(()),
            other => Err(other.refusal().to_owned()),
        }
    }

    /// SPEC-013, second slice: as `ask`, with `extra` keys (`commands`, `reason`, `diff`) on the card.
    #[allow(clippy::too_many_arguments)]
    pub async fn ask_with(
        &self,
        files: &Files,
        tool: &str,
        risk: Risk,
        summary: String,
        extra: Value,
        cwd: &str,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if !self.on || risk == Risk::None {
            return Ok(());
        }
        match self
            .card(files, tool, risk, summary, extra, cwd, cancel, self.wait)
            .await
        {
            Outcome::Allow => Ok(()),
            other => Err(other.refusal().to_owned()),
        }
    }

    /// SPEC-015 FR-12: the owner's consent to an OAuth client, on the same card whatever
    /// `APPROVALS` says. No shell or no answer in 120 s is a refusal.
    pub async fn consent(&self, files: &Files, name: &str, full: bool, summary: String) -> bool {
        let label: String = format!("OAuth: {name}").chars().take(64).collect();
        let risk = if full { Risk::Critical } else { Risk::High };
        let summary: String = summary.chars().take(SUMMARY).collect();
        let none = CancellationToken::new();
        self.card(
            files,
            &label,
            risk,
            summary,
            Value::Null,
            "",
            &none,
            consent_wait(),
        )
        .await
            == Outcome::Allow
    }

    /// One card: the question, the wait and the audit records.
    #[allow(clippy::too_many_arguments)]
    async fn card(
        &self,
        files: &Files,
        tool: &str,
        risk: Risk,
        summary: String,
        extra: Value,
        cwd: &str,
        cancel: &CancellationToken,
        wait: Duration,
    ) -> Outcome {
        let id = new_id();
        let details = [
            ("id", Noted::Text(&id)),
            ("tool", Noted::Text(tool)),
            ("risk", Noted::Text(risk.as_str())),
        ];
        files.audit("APPROVAL_REQUEST", &details);
        let (tx, rx) = oneshot::channel();
        let shell = {
            let mut inner = self.lock();
            if inner.shell {
                inner.pending.insert(id.clone(), tx);
            }
            inner.shell
        };
        let outcome = if !shell {
            Outcome::Unavailable
        } else {
            let mut request = json!({
                "type": "approval:request",
                "id": id,
                "tool": tool,
                "risk": risk.as_str(),
                "cwd": cwd,
                "summary": summary,
                "expires_in_ms": wait.as_millis() as u64,
            });
            // Only what the card shows; never in the audit (SPEC-013, second slice).
            if let (Value::Object(extra), Some(request)) = (extra, request.as_object_mut()) {
                for (key, value) in extra {
                    if matches!(key.as_str(), "commands" | "reason" | "diff") {
                        request.insert(key, value);
                    }
                }
            }
            (self.emit)(request);
            let outcome = tokio::select! {
                answer = rx => match answer {
                    Ok(true) => Outcome::Allow,
                    Ok(false) => Outcome::Deny,
                    Err(_) => Outcome::Unavailable,
                },
                () = tokio::time::sleep(wait) => Outcome::Timeout,
                () = cancel.cancelled() => Outcome::Cancel,
                () = self.stop.cancelled() => Outcome::Shutdown,
            };
            // A late answer finds nothing to answer.
            self.lock().pending.remove(&id);
            (self.emit)(json!({"type": "approval:closed", "id": id, "outcome": outcome.as_str()}));
            outcome
        };
        let details = [
            ("id", Noted::Text(&id)),
            ("tool", Noted::Text(tool)),
            ("risk", Noted::Text(risk.as_str())),
            ("outcome", Noted::Text(outcome.as_str())),
        ];
        files.audit("APPROVAL_DECISION", &details);
        outcome
    }
}

/// 60 s; a debug build lets the tests shorten it with `MCP_APPROVAL_TIMEOUT_MS`, a release build
/// does not read it.
fn wait() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MCP_APPROVAL_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
    {
        return Duration::from_millis(ms);
    }
    WAIT
}

/// 120 s for an OAuth consent; a debug build reads `MCP_CONSENT_TIMEOUT_MS`.
fn consent_wait() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MCP_CONSENT_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
    {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(120)
}

/// 128 random bits as hex (FR-4).
fn new_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // No randomness: an id nobody can guess is impossible, so none is handed out twice either.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        bytes[..8].copy_from_slice(&n.to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    #[test]
    fn risk_follows_the_tool_and_its_arguments() {
        assert_eq!(risk(FILE_READ, None, None), Risk::None);
        assert_eq!(risk("browser_get_content", None, None), Risk::None);
        assert_eq!(risk(FILE_MKDIR, None, None), Risk::Low);
        assert_eq!(risk(FILE_WRITE, None, Some(false)), Risk::Low);
        assert_eq!(risk(FILE_WRITE, None, Some(true)), Risk::High);
        assert_eq!(risk(FILE_WRITE, None, None), Risk::High);
        let append = args(&[("append", Value::Bool(true))]);
        assert_eq!(risk(FILE_WRITE, Some(&append), Some(false)), Risk::High);
        let recursive = args(&[("recursive", Value::Bool(true))]);
        assert_eq!(risk(FILE_DELETE, Some(&recursive), None), Risk::Critical);
        assert_eq!(risk(FILE_DELETE, None, None), Risk::High);
        assert_eq!(risk(TERMINAL_EXECUTE, None, None), Risk::Critical);
        let shot = args(&[("path", Value::String("a.png".into()))]);
        assert_eq!(risk("browser_screenshot", Some(&shot), None), Risk::Low);
        assert_eq!(risk("browser_screenshot", None, None), Risk::None);
        assert_eq!(risk("browser_click", None, None), Risk::High);
    }

    #[test]
    fn a_summary_is_masked_and_bounded() {
        let long = "x".repeat(5000);
        let a = args(&[
            ("command", Value::String(format!("echo SECRET {long}"))),
            ("shell", Value::String("powershell".into())),
        ]);
        let text = summary(Some(&a), |s| s.replace("SECRET", "***"));
        assert!(text.starts_with("shell: powershell\ncommand: echo *** x"));
        assert!(!text.contains("SECRET"));
        assert_eq!(text.chars().count(), SUMMARY + 1);
    }

    fn listening(on: bool, shell: bool) -> (Approvals, Arc<Mutex<Vec<Value>>>) {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let seen = frames.clone();
        let mut a = Approvals::new(on, shell, CancellationToken::new());
        a.wait = Duration::from_millis(200);
        a.emit = Arc::new(move |f| seen.lock().unwrap().push(f));
        (a, frames)
    }
    fn files() -> Files {
        use mcp_terminal_core::Workspace;
        let root = r"C:\fixture-root";
        Files::new(
            Workspace::new(root, "", &[]),
            root.to_owned(),
            "",
            "",
            "",
            64,
        )
    }
    async fn first_id(frames: &Arc<Mutex<Vec<Value>>>) -> String {
        for _ in 0..100 {
            if let Some(f) = frames.lock().unwrap().first() {
                return f["id"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("no request was sent");
    }

    #[tokio::test]
    async fn off_and_no_risk_do_not_ask() {
        let (a, frames) = listening(false, true);
        let none = CancellationToken::new();
        assert!(
            a.ask(
                &files(),
                TERMINAL_EXECUTE,
                Risk::Critical,
                String::new(),
                "",
                &none
            )
            .await
            .is_ok()
        );
        let (b, _) = listening(true, true);
        assert!(
            b.ask(&files(), FILE_READ, Risk::None, String::new(), "", &none)
                .await
                .is_ok()
        );
        assert!(frames.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn allow_runs_once_and_a_second_answer_is_nothing() {
        let (a, frames) = listening(true, true);
        let answer = a.clone();
        let seen = frames.clone();
        let reply = tokio::spawn(async move {
            let id = first_id(&seen).await;
            answer.respond(&id, true);
            answer.respond(&id, false);
            id
        });
        let none = CancellationToken::new();
        let got = a
            .ask(
                &files(),
                FILE_WRITE,
                Risk::High,
                "path: a".into(),
                r"C:\x",
                &none,
            )
            .await;
        assert!(got.is_ok());
        let id = reply.await.unwrap();
        let frames = frames.lock().unwrap();
        assert_eq!(frames[0]["type"], "approval:request");
        assert_eq!(frames[0]["risk"], "high");
        assert_eq!(frames[0]["summary"], "path: a");
        assert_eq!(frames[1]["type"], "approval:closed");
        assert_eq!(frames[1]["id"], id.as_str());
        assert_eq!(frames[1]["outcome"], "allow");
        assert_eq!(id.len(), 32);
    }

    #[tokio::test]
    async fn deny_timeout_no_shell_and_cancel_refuse() {
        let none = CancellationToken::new();
        let (a, frames) = listening(true, true);
        let answer = a.clone();
        let seen = frames.clone();
        tokio::spawn(async move { answer.respond(&first_id(&seen).await, false) });
        let denied = a
            .ask(&files(), FILE_DELETE, Risk::High, String::new(), "", &none)
            .await;
        assert_eq!(denied.unwrap_err(), "Denied by the owner.");

        let (a, frames) = listening(true, true);
        let late = a
            .ask(&files(), FILE_DELETE, Risk::High, String::new(), "", &none)
            .await;
        assert_eq!(late.unwrap_err(), "Approval timed out after 60 s.");
        let id = frames.lock().unwrap()[0]["id"].as_str().unwrap().to_owned();
        a.respond(&id, true); // a late answer finds nothing
        assert_eq!(frames.lock().unwrap()[1]["outcome"], "timeout");

        let (a, frames) = listening(true, false);
        let alone = a
            .ask(
                &files(),
                TERMINAL_EXECUTE,
                Risk::Critical,
                String::new(),
                "",
                &none,
            )
            .await;
        assert_eq!(
            alone.unwrap_err(),
            "Approval is unavailable: no shell is connected."
        );
        assert!(frames.lock().unwrap().is_empty());

        let (a, _) = listening(true, true);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let gone = a
            .ask(
                &files(),
                TERMINAL_EXECUTE,
                Risk::Critical,
                String::new(),
                "",
                &cancel,
            )
            .await;
        assert!(gone.unwrap_err().contains("cancelled"));
    }

    #[tokio::test]
    async fn two_calls_wait_apart_and_a_gone_shell_refuses_both() {
        let (a, frames) = listening(true, true);
        let none = CancellationToken::new();
        let (one, two) = (a.clone(), a.clone());
        let n1 = none.clone();
        let n2 = none.clone();
        let first = tokio::spawn(async move {
            one.ask(&files(), FILE_WRITE, Risk::High, String::new(), "", &n1)
                .await
        });
        let second = tokio::spawn(async move {
            two.ask(&files(), FILE_WRITE, Risk::High, String::new(), "", &n2)
                .await
        });
        for _ in 0..100 {
            if frames.lock().unwrap().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let ids: Vec<String> = frames
            .lock()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_str().unwrap().to_owned())
            .collect();
        assert_ne!(ids[0], ids[1]);
        a.shell_gone();
        assert!(first.await.unwrap().unwrap_err().contains("unavailable"));
        assert!(second.await.unwrap().unwrap_err().contains("unavailable"));
    }
}
