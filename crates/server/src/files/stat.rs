//! `file_stat`: what is under a path, described from an open handle.
use super::{
    Files,
    error::{Refusal, failure},
    held::{Want, hold, plain},
};
use mcp_terminal_core::{json::Json, text};
use mcp_terminal_handles as handles;
use std::{
    fs::Metadata,
    io,
    time::{SystemTime, UNIX_EPOCH},
};

impl Files {
    /// `file_stat`: metadata only, so server configuration is described too, marked as protected.
    pub fn stat(&self, input: &str, cwd: &str) -> Result<Json, Refusal> {
        let (target, _) = self.locate(input, cwd, None)?;
        self.stat_at(input, &target)
    }
    /// What `stat` answers about `target`, the path `locate` let through for `input`.
    pub(super) fn stat_at(&self, input: &str, target: &str) -> Result<Json, Refusal> {
        let lstat = |error: io::Error| failure(&error, "lstat", Some(target));
        // The path itself, a link not followed: open, judged by where the handle is, described from it.
        let itself = hold(target, Want::Facts, false).map_err(lstat)?;
        self.admit(&itself, input, target, None)?;
        let own = itself.file.metadata().map_err(lstat)?;
        let kind = |meta: &Metadata| if meta.is_dir() { "directory" } else { "file" };
        // A link is described by what it leads to, as `stat` after `lstat` does in the reference. What
        // it leads to is opened and judged in the same way.
        let to = if own.file_type().is_symlink() {
            let to = hold(target, Want::Facts, true).ok();
            if let Some(to) = &to {
                self.admit(to, input, target, None)?;
            }
            Some(to)
        } else {
            None
        };
        let real = match &to {
            Some(Some(to)) => to.real.as_deref(),
            _ => itself.real.as_deref(),
        };
        let mut fields = vec![("path", Json::Str(target.to_owned()))];
        let blocked = self.blocked(target, real);
        if blocked {
            fields.push(("protected", Json::Bool(true)));
        }
        let led = to.map(|to| to.and_then(|to| to.file.metadata().ok()));
        match &led {
            None => fields.push(("type", Json::Str(kind(&own).to_owned()))),
            Some(to) => {
                fields.push(("type", Json::Str("symlink".to_owned())));
                let target_type = to.as_ref().map_or("missing", kind);
                fields.push(("target_type", Json::Str(target_type.to_owned())));
                if let Some(name) = handles::link_target(&itself.file).ok().and_then(plain) {
                    fields.push(("link_target", Json::Str(name)));
                }
            }
        }
        // A link that leads nowhere is refused by `locate`; should one get here, it is described by itself.
        let shown = led.flatten().unwrap_or(own);
        let form: u64 = if shown.file_type().is_symlink() {
            0o120000
        } else if shown.is_dir() {
            0o040000
        } else {
            0o100000
        };
        let access = if shown.permissions().readonly() {
            0o444
        } else {
            0o666
        };
        let size = if shown.is_dir() { 0 } else { shown.len() };
        fields.push(("size", Json::Num(size)));
        fields.push(("created_at", Json::Str(stamp(shown.created()))));
        fields.push(("modified_at", Json::Str(stamp(shown.modified()))));
        fields.push(("mode", Json::Num(form | access)));
        // SPEC-016 FR-3: a file that may be read gets its fingerprint, a folder `null`.
        if self.v2 {
            let print = (!shown.is_dir() && !blocked)
                .then(|| hold(target, Want::Bytes, true).ok())
                .flatten()
                .filter(|opened| self.inside(opened))
                .and_then(|mut opened| super::fingerprint(&mut opened.file).ok());
            fields.push(("fingerprint", print.map_or(Json::Null, Json::Str)));
        }
        Ok(Json::Map(fields))
    }
}

/// A file time as the reference prints it.
pub(super) fn stamp(time: io::Result<SystemTime>) -> String {
    match time.map(|time| time.duration_since(UNIX_EPOCH)) {
        Ok(Ok(after)) => text::iso_time(after.as_secs() as i64, after.subsec_nanos()),
        // Before 1970: the same instant, counted from the other side.
        Ok(Err(before)) => {
            let before = before.duration();
            let carry = i64::from(before.subsec_nanos() > 0);
            text::iso_time(
                -(before.as_secs() as i64) - carry,
                (1_000_000_000 - before.subsec_nanos()) % 1_000_000_000,
            )
        }
        Err(_) => text::iso_from_ms(0),
    }
}
