//! What the server prints: control frames by contracts/control.md and ordinary lines, sorted into
//! log entries the way desktop/src/main/server-manager.ts sorts them (SPEC-012 FR-2 to FR-4).

use crate::config::TUNNEL_PROVIDERS;
use crate::lines::MAX_CONTROL_FRAME_UNITS;
use crate::{ids, js};
use fancy_regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

pub const CONTROL_PREFIX: &str = "[CTL] ";
const TUNNEL_STATES: [&str; 5] = ["disabled", "starting", "connected", "unverified", "error"];

/// `/\[AUDIT\]\s*([^|]+)\|\s*([^|]+)\|\s*(.*)/` with `\s` and `.` as JavaScript understands them.
static AUDIT: LazyLock<Regex> = LazyLock::new(|| {
    let s = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
    Regex::new(&format!(
        r"\[AUDIT\]{s}*([^|]+)\|{s}*([^|]+)\|{s}*([^\n\r\x{{2028}}\x{{2029}}]*)"
    ))
    .expect("the audit pattern is a valid expression")
});

/// One entry of the window's log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub id: String,
    pub timestamp: String,
    /// `info`, `audit`, `error`, `warn` or `mcp`.
    pub kind: &'static str,
    /// `command`, `file` or `general`, when the line says which.
    pub category: Option<&'static str>,
    pub message: String,
    pub raw: Option<String>,
}

impl LogEntry {
    pub fn new(
        message: impl Into<String>,
        kind: &'static str,
        category: Option<&'static str>,
        raw: Option<&str>,
    ) -> Self {
        Self {
            id: ids::uuid(),
            timestamp: ids::local_time(),
            kind,
            category,
            message: message.into(),
            raw: raw.map(str::to_owned),
        }
    }

    /// The entry as the window receives it: absent fields are left out, as Electron leaves them out.
    pub fn to_json(&self) -> Value {
        let mut entry = json!({ "id": self.id, "timestamp": self.timestamp, "type": self.kind, "message": self.message });
        if let Some(category) = self.category {
            entry["category"] = json!(category);
        }
        if let Some(raw) = &self.raw {
            entry["raw"] = json!(raw);
        }
        entry
    }
}

/// A line of the server's stdout.
pub enum Line<'a> {
    /// The JSON of a control frame, without its prefix.
    Control(&'a str),
    Log(LogEntry),
}

/// Sorts the whole lines of one piece of stdout. A frame over the limit gives nothing.
pub fn sort(text: &str, mut each: impl FnMut(Line<'_>)) {
    // `text.split(/\r?\n/)`: a carriage return goes only together with its line feed.
    let pieces: Vec<&str> = text.split('\n').collect();
    let last = pieces.len() - 1;
    for (index, piece) in pieces.into_iter().enumerate() {
        let line = if index < last {
            piece.strip_suffix('\r').unwrap_or(piece)
        } else {
            piece
        };
        if js::trim(line).is_empty() {
            continue;
        }
        if let Some(frame) = line.strip_prefix(CONTROL_PREFIX) {
            if js::len(line) <= MAX_CONTROL_FRAME_UNITS {
                each(Line::Control(frame));
            }
            continue;
        }
        each(Line::Log(classify(line)));
    }
}

fn classify(line: &str) -> LogEntry {
    if line.starts_with("[AUDIT]")
        && let Ok(Some(found)) = AUDIT.captures(line)
        && let (Some(action), Some(details)) = (found.get(2), found.get(3))
    {
        let action = js::trim(action.as_str());
        let category = if action.starts_with("file") {
            "file"
        } else if action.starts_with("terminal") {
            "command"
        } else {
            "general"
        };
        let message = format!(
            "[AUDIT] {}: {}",
            action.to_uppercase(),
            js::trim(details.as_str())
        );
        return LogEntry::new(message, "audit", Some(category), Some(line));
    }
    if line.starts_with("MCP Terminal listening on") {
        return LogEntry::new(line, "mcp", None, None);
    }
    if line.starts_with("[MCP]") {
        return LogEntry::new(line, "info", Some("general"), Some(line));
    }
    if line.starts_with("[Ngrok]") {
        let failed = line.contains("failed") || line.contains("error");
        return LogEntry::new(
            line,
            if failed { "warn" } else { "info" },
            Some("general"),
            Some(line),
        );
    }
    let lower = line.to_lowercase();
    let failed = lower.contains("error") || lower.contains("failed");
    LogEntry::new(
        line,
        if failed { "error" } else { "info" },
        None,
        Some(line),
    )
}

/// What one piece of stderr becomes: its lines stay one entry.
pub fn stderr_entry(text: &str) -> Option<LogEntry> {
    let message = js::trim(text);
    (!message.is_empty()).then(|| LogEntry::new(message, "error", None, Some(text)))
}

/// An event of the server that the manager acts on.
#[derive(Debug, PartialEq)]
pub enum Event {
    Ready,
    /// The text the window shows.
    Error(String),
    Tunnel {
        provider: String,
        state: String,
        url: Option<String>,
        error: Option<String>,
    },
    Snapshot(Value),
    /// SPEC-013: a call waits for the owner; the frame as the window gets it.
    Approval(Value),
    /// SPEC-014: the answer to one `history:*` command, as the server sent it.
    HistoryResult(Value),
    /// SPEC-013: the call with this `id` no longer waits.
    ApprovalClosed {
        id: String,
        outcome: String,
    },
}

/// 32 hex characters, as the server makes them.
fn approval_id(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Reads a control frame. Text that is not JSON, events of a later version and events of a wrong
/// shape give nothing, and nothing of them reaches the log.
pub fn event(frame: &str) -> Option<Event> {
    let value: Value = serde_json::from_str(frame).ok()?;
    let message = value.as_object()?;
    let text = |key: &str| message.get(key).and_then(Value::as_str);
    match message.get("type")?.as_str()? {
        "server:ready" => Some(Event::Ready),
        "server:error" => {
            let code = text("code").unwrap_or("error");
            let port = message.get("port").and_then(Value::as_f64);
            Some(Event::Error(match port {
                Some(port) if code == "EADDRINUSE" => {
                    let port = js::number(port);
                    format!(
                        "Port {port} is already in use by another process. Stop it or choose another port in Settings."
                    )
                }
                _ => js::trim(&format!(
                    "Server could not start: {code} {}",
                    text("message").unwrap_or("")
                ))
                .to_owned(),
            }))
        }
        "tunnel:status" => {
            let (provider, state) = (text("provider")?, text("state")?);
            if !TUNNEL_PROVIDERS.contains(&provider) || !TUNNEL_STATES.contains(&state) {
                return None;
            }
            Some(Event::Tunnel {
                provider: provider.to_owned(),
                state: state.to_owned(),
                url: text("url").map(str::to_owned),
                error: text("error").map(str::to_owned),
            })
        }
        "monitor:snapshot" => {
            let snapshot = message.get("snapshot")?;
            let shaped = snapshot.get("sampledAt").is_some_and(Value::is_number)
                && snapshot.get("recentClients").is_some_and(Value::is_array)
                && snapshot.get("operations").is_some_and(Value::is_array);
            (snapshot.is_object() && shaped).then(|| Event::Snapshot(snapshot.clone()))
        }
        "approval:request" => {
            let id = approval_id(message.get("id"))?;
            let tool = text("tool").filter(|t| !t.is_empty() && t.len() <= 64)?;
            let risk = text("risk").filter(|r| ["low", "high", "critical"].contains(r))?;
            let expires = message.get("expires_in_ms").and_then(Value::as_u64)?;
            let mut card = serde_json::json!({
                "type": "approval:request",
                "id": id,
                "tool": tool,
                "risk": risk,
                "cwd": text("cwd").unwrap_or(""),
                "summary": text("summary").unwrap_or(""),
                "expires_in_ms": expires,
            });
            // SPEC-013, second slice: the parsed commands and the diff, only in their own shape.
            if let Some(commands) = message
                .get("commands")
                .and_then(Value::as_array)
                .filter(|c| c.len() <= 512 && c.iter().all(Value::is_string))
            {
                card["commands"] = Value::Array(commands.clone());
                card["commands_truncated"] =
                    Value::Bool(message.get("commands_truncated") == Some(&Value::Bool(true)));
            }
            if let Some(reason) = text("reason").filter(|r| r.len() <= 64) {
                card["reason"] = Value::String(reason.to_owned());
            }
            if let Some(diff) = message.get("diff").filter(|d| d.is_object()) {
                card["diff"] = diff.clone();
            }
            Some(Event::Approval(card))
        }
        // SPEC-015: `token:result` goes the same way; its secret is never logged.
        // SPEC-021: `room:result` too; an invitation code goes to the window only.
        "history:result" | "token:result" | "room:result" => message
            .get("request_id")
            .is_some_and(Value::is_string)
            .then(|| Event::HistoryResult(serde_json::json!(message))),
        // SPEC-021-rooms-4 FR-25: a room changed; the window asks for the list again.
        "room:changed" => Some(Event::HistoryResult(serde_json::json!(message))),
        "approval:closed" => Some(Event::ApprovalClosed {
            id: approval_id(message.get("id"))?.to_owned(),
            outcome: text("outcome").unwrap_or("unavailable").to_owned(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(text: &str) -> Vec<(&'static str, Option<&'static str>, String, Option<String>)> {
        let mut seen = Vec::new();
        sort(text, |line| {
            if let Line::Log(entry) = line {
                seen.push((entry.kind, entry.category, entry.message, entry.raw));
            }
        });
        seen
    }

    #[test]
    fn audit_lines_get_their_category() {
        let seen = entries(
            "[AUDIT] t | file_write | {\"path\":\"a.txt\"}\r\n[AUDIT] t | terminal_execute | dir\n[AUDIT] t | workspace_set_cwd | x\n[AUDIT] no separators here\n",
        );
        assert_eq!(
            seen[0],
            (
                "audit",
                Some("file"),
                "[AUDIT] FILE_WRITE: {\"path\":\"a.txt\"}".to_owned(),
                Some("[AUDIT] t | file_write | {\"path\":\"a.txt\"}".to_owned())
            )
        );
        assert_eq!((seen[1].1, seen[2].1), (Some("command"), Some("general")));
        assert_eq!(
            seen[3],
            (
                "info",
                None,
                "[AUDIT] no separators here".to_owned(),
                Some("[AUDIT] no separators here".to_owned())
            )
        );
    }

    #[test]
    fn other_lines_are_sorted_by_their_words() {
        let seen = entries(
            "MCP Terminal listening on http://127.0.0.1:1\n[MCP] session opened\n[Ngrok] reconnect failed\n[Ngrok] connected\nSomething FAILED here\n   \nall good",
        );
        let kinds: Vec<_> = seen
            .iter()
            .map(|entry| (entry.0, entry.1, entry.3.is_some()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("mcp", None, false),
                ("info", Some("general"), true),
                ("warn", Some("general"), true),
                ("info", Some("general"), true),
                ("error", None, true),
                ("info", None, true)
            ]
        );
    }

    #[test]
    fn control_frames_never_become_entries() {
        let mut frames = Vec::new();
        sort(
            "[CTL] not-json\n[CTL] {\"type\":\"server:ready\"}\r\n",
            |line| {
                if let Line::Control(frame) = line {
                    frames.push(frame.to_owned());
                }
            },
        );
        assert_eq!(frames, ["not-json", "{\"type\":\"server:ready\"}"]);
        assert_eq!(event(&frames[0]), None);
        assert_eq!(event(&frames[1]), Some(Event::Ready));
        assert!(entries("[CTL] not-json\n").is_empty());
    }

    #[test]
    fn events_are_checked_before_they_are_believed() {
        assert_eq!(event(r#"{"type":"future:v2"}"#), None);
        assert_eq!(event(r#"["server:ready"]"#), None);
        assert_eq!(
            event(r#"{"type":"server:error","code":"EADDRINUSE","port":31415,"message":"test"}"#),
            Some(Event::Error("Port 31415 is already in use by another process. Stop it or choose another port in Settings.".to_owned()))
        );
        assert_eq!(
            event(r#"{"type":"server:error","code":"EACCES"}"#),
            Some(Event::Error("Server could not start: EACCES".to_owned()))
        );
        assert_eq!(
            event(r#"{"type":"server:error","code":"EADDRINUSE","port":"1"}"#),
            Some(Event::Error(
                "Server could not start: EADDRINUSE".to_owned()
            ))
        );
        assert_eq!(
            event(r#"{"type":"tunnel:status","provider":"frp","state":"connected"}"#),
            None
        );
        assert_eq!(
            event(r#"{"type":"tunnel:status","provider":"ngrok","state":"gone"}"#),
            None
        );
        assert_eq!(
            event(
                r#"{"type":"tunnel:status","provider":"ngrok","state":"connected","url":"https://a.invalid"}"#
            ),
            Some(Event::Tunnel {
                provider: "ngrok".to_owned(),
                state: "connected".to_owned(),
                url: Some("https://a.invalid".to_owned()),
                error: None
            })
        );
        assert_eq!(
            event(r#"{"type":"monitor:snapshot","snapshot":{"sampledAt":1,"recentClients":[]}}"#),
            None
        );
        assert!(matches!(
            event(
                r#"{"type":"monitor:snapshot","snapshot":{"sampledAt":1,"recentClients":[],"operations":[]}}"#
            ),
            Some(Event::Snapshot(_))
        ));
    }

    #[test]
    fn one_piece_of_stderr_is_one_entry() {
        let entry = stderr_entry("first problem\nsecond problem\n").expect("an entry");
        assert_eq!(
            (entry.kind, entry.message.as_str(), entry.raw.as_deref()),
            (
                "error",
                "first problem\nsecond problem",
                Some("first problem\nsecond problem\n")
            )
        );
        assert!(stderr_entry(" \n").is_none());
    }
}
