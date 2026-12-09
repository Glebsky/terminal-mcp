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
    /// No value, as `null` of the reference.
    Null,
}

/// The line that tells the owner what a failed call could not clean up after itself.
fn leftover(what: &str, path: &str, error: &io::Error, secrets: &[String]) -> String {
    let path = protect::scrub(path, secrets);
    format!("[WARN] {what}: {} ({error})", Json::quoted(&path))
}

impl Files {
    /// The trace of a `terminal_execute` call, with the fields of the reference: a flag that is not
    /// set is left out, as `undefined` there.
    pub fn audit_terminal(
        &self,
        command: &str,
        shell: &str,
        cwd: &str,
        run: &crate::terminal::Run,
    ) {
        let code = run
            .exit_code
            .map_or(Noted::Null, |code| Noted::Count(u64::from(code)));
        let mut details = vec![
            ("command", Noted::Text(command)),
            ("shell", Noted::Text(shell)),
            ("cwd", Noted::Text(cwd)),
            ("exitCode", code),
            ("timedOut", Noted::Flag(run.timed_out)),
        ];
        if run.background_left {
            details.push(("backgroundLeft", Noted::Flag(true)));
        }
        if run.aborted {
            details.push(("aborted", Noted::Flag(true)));
        }
        self.audit(mcp_terminal_core::TERMINAL_EXECUTE, &details);
    }
    /// Something a failed call could not clean up stays on disk: a temporary file, or what a move
    /// had put aside. The reference says nothing about it. The call answers what it answered before;
    /// the owner gets one line among the errors of this process, with nothing secret in it.
    pub(super) fn left(&self, what: &str, path: &str, error: &io::Error) {
        let line = leftover(what, path, error, self.workspace.secrets());
        let _ = writeln!(io::stderr(), "{line}");
    }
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
                Noted::Null => ("null".to_owned(), false),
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

#[cfg(test)]
mod tests {
    use super::leftover;
    use std::io;

    #[test]
    fn what_a_failed_call_left_behind_is_told_without_a_credential() {
        let secrets = ["s3cret-value-123".to_owned()];
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        let line = leftover(
            "file_write left a temporary file",
            r"C:\root\.a.txt.1.s3cret-value-123.tmp",
            &denied,
            &secrets,
        );
        assert!(
            line.starts_with("[WARN] file_write left a temporary file: \"C:\\\\root\\\\.a.txt.1.")
        );
        assert!(
            line.contains("[REDACTED]") && !line.contains("s3cret"),
            "{line}"
        );
        assert!(line.ends_with(&format!("({denied})")), "{line}");
    }
}
