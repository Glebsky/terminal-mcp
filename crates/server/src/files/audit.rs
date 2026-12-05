//! The trace a call leaves for the owner: one line for the desktop and one record in the audit file.
use super::{Files, held::verbatim};
use mcp_terminal_core::{json::Json, protect, text};
use std::{
    fs::OpenOptions,
    io::{self, Write},
    time::{SystemTime, UNIX_EPOCH},
};

/// One value of an audit record: text is shown without credentials, a count and a flag as they are.
pub(super) enum Noted<'a> {
    Text(&'a str),
    Count(u64),
    Flag(bool),
}

impl Files {
    /// A trace for the owner, as `auditLog` of the reference leaves it, with nothing secret
    /// in it: one line for the desktop, which reads the output of this process, and one in the audit file.
    pub(super) fn audit(&self, action: &str, details: &[(&str, Noted<'_>)]) {
        let secrets = self.workspace.secrets();
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let time = text::iso_from_ms(now.map_or(0, |now| now.as_millis() as i64));
        // The line names every value that is not empty; the record in the file holds them all.
        let (mut shown, mut fields) = (Vec::new(), String::new());
        for (key, value) in details {
            let (value, empty) = match value {
                Noted::Text(text) => {
                    let clean = protect::scrub(text, secrets);
                    (Json::quoted(&clean), clean.is_empty())
                }
                Noted::Count(count) => (count.to_string(), false),
                Noted::Flag(flag) => (flag.to_string(), false),
            };
            if !empty {
                shown.push(format!("{key}={value}"));
            }
            fields.push_str(&format!(",{}:{value}", Json::quoted(key)));
        }
        {
            let mut out = io::stdout().lock();
            let _ = writeln!(out, "[AUDIT] {time} | {action:<17} | {}", shown.join(" "));
            let _ = out.flush();
        }
        let Some(file) = &self.audit_file else { return };
        let record = format!(
            "{{\"timestamp\":{},\"action\":{}{fields}}}\n",
            Json::quoted(&time),
            Json::quoted(action)
        );
        let written = OpenOptions::new()
            .append(true)
            .create(true)
            .open(verbatim(file))
            .and_then(|mut log| log.write_all(record.as_bytes()));
        if let Err(error) = written {
            let _ = writeln!(
                io::stderr(),
                "[AUDIT] Failed to write AUDIT_LOG_FILE: {error}"
            );
        }
    }
}
