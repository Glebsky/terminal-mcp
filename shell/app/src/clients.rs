//! SPEC-017, first slice: Cursor's global `mcp.json` gets an entry for this server, and only when
//! the owner presses the button. Strict JSON, a byte copy before each write, a temporary file and a
//! rename, and an undo of the last write. The secret of a token never reaches a log or an error.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The name of the entry in `mcpServers`.
pub const NAME: &str = "mcp-terminal";

/// How the client gets in, from the settings of the shell's `.env` (FR-4).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    OAuth,
    Token,
    Off,
}

impl Mode {
    fn of(env: &BTreeMap<String, String>) -> Self {
        let on = |key: &str| {
            env.get(key)
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("on"))
        };
        if on("OAUTH") && on("ACCESS_TOKENS") {
            Self::OAuth
        } else if on("ACCESS_TOKENS") {
            Self::Token
        } else {
            Self::Off
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::Token => "token",
            Self::Off => "off",
        }
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis())
}

/// A debug build may point a folder elsewhere for the checks (FR-2).
fn overridden(key: &str) -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    } else {
        None
    }
}

/// `%USERPROFILE%\.cursor`.
fn cursor_folder() -> Option<PathBuf> {
    overridden("MCP_CURSOR_DIR").or_else(|| {
        std::env::var_os("USERPROFILE")
            .filter(|value| !value.is_empty())
            .map(|home| PathBuf::from(home).join(".cursor"))
    })
}

/// `%LOCALAPPDATA%\MCP Terminal Data\clients` (FR-6).
fn copies_folder() -> Option<PathBuf> {
    overridden("MCP_CLIENTS_DIR").or_else(|| {
        std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(|base| {
                PathBuf::from(base)
                    .join("MCP Terminal Data")
                    .join("clients")
            })
    })
}

/// FNV-1a over the bytes: enough to see that a file changed after our write, nothing secret in it.
fn mark(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:016x}-{}", hash, bytes.len())
}

/// What the file holds now.
enum Found {
    /// No `mcp.json` yet.
    New,
    /// A strict JSON object; the entry is not there.
    Add(Map<String, Value>, Vec<u8>),
    /// Our entry is there already, as we would write it.
    Same,
    /// Another entry has our name.
    Taken,
    /// Broken JSON, comments, or another shape.
    Invalid(String),
}

fn ours(entry: &Value, url: &str, mode: Mode) -> bool {
    let Some(fields) = entry.as_object() else {
        return false;
    };
    if fields.get("url").and_then(Value::as_str) != Some(url) {
        return false;
    }
    match mode {
        Mode::OAuth => fields.len() == 1,
        Mode::Token => {
            fields.len() == 2
                && fields["headers"]
                    .as_object()
                    .filter(|headers| headers.len() == 1)
                    .and_then(|headers| headers.get("Authorization"))
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.starts_with("Bearer mt_"))
        }
        Mode::Off => false,
    }
}

fn look(file: &Path, url: &str, mode: Mode) -> Found {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::New,
        Err(error) => return Found::Invalid(format!("cannot read the file: {error}")),
    };
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let Ok(Value::Object(top)) = serde_json::from_slice::<Value>(text) else {
        return Found::Invalid(
            "not strict JSON with an object at the top (comments are not taken)".to_owned(),
        );
    };
    match top.get("mcpServers") {
        None => Found::Add(top, bytes),
        Some(Value::Object(servers)) => match servers.get(NAME) {
            None => Found::Add(top, bytes),
            Some(entry) if ours(entry, url, mode) => Found::Same,
            Some(_) => Found::Taken,
        },
        Some(_) => Found::Invalid("mcpServers is not an object".to_owned()),
    }
}

/// What the shell knows: the server's state and port, and the `.env` it was started with.
pub struct Context {
    pub running: bool,
    pub port: u64,
    pub env: BTreeMap<String, String>,
}

impl Context {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }
}

/// What the card shows before the press (FR-1..FR-5). Nothing is written.
pub fn check(context: &Context) -> Value {
    let mode = Mode::of(&context.env);
    let url = context.url();
    let folder = cursor_folder();
    let found = folder.as_ref().is_some_and(|folder| folder.is_dir());
    let file = folder.as_ref().map(|folder| folder.join("mcp.json"));
    let state = match (&file, found) {
        (Some(file), true) => match look(file, &url, mode) {
            Found::New => json!({ "state": "new" }),
            Found::Add(..) => json!({ "state": "add" }),
            Found::Same => json!({ "state": "same" }),
            Found::Taken => json!({ "state": "taken" }),
            Found::Invalid(why) => json!({ "state": "invalid", "message": why }),
        },
        _ => json!({ "state": "missing" }),
    };
    let mut answer = json!({
        "client": "cursor",
        "path": file.map(|file| file.display().to_string()),
        "running": context.running,
        "url": url,
        "mode": mode.word(),
        "undo": last_path().is_some_and(|last| last.is_file()),
    });
    if let (Some(into), Value::Object(from)) = (answer.as_object_mut(), state) {
        into.extend(from);
    }
    answer
}

fn last_path() -> Option<PathBuf> {
    copies_folder().map(|folder| folder.join("last.json"))
}

/// Writes through a temporary file next to the target and a rename over it (FR-6).
fn replace(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = file.with_extension("json.mcp-terminal.tmp");
    let written = (|| {
        let mut out = fs::File::create(&temporary)?;
        out.write_all(bytes)?;
        out.sync_all()
    })();
    if let Err(error) = written.and_then(|()| fs::rename(&temporary, file)) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

/// The press: the entry goes into the file (FR-4..FR-6). `secret` is the token the window has just
/// created when the way in is a named token; it is written into the file and nowhere else.
pub fn write(
    context: &Context,
    secret: Option<&str>,
    token_id: Option<&str>,
) -> Result<Value, String> {
    let mode = Mode::of(&context.env);
    if !context.running {
        return Err("The server is not running: start it first.".to_owned());
    }
    let header = match (mode, secret) {
        (Mode::Off, _) => {
            return Err(
                "Neither OAUTH nor ACCESS_TOKENS is on: turn one on in the settings first."
                    .to_owned(),
            );
        }
        (Mode::OAuth, _) => None,
        (Mode::Token, Some(secret)) if secret.starts_with("mt_") => {
            Some(format!("Bearer {secret}"))
        }
        (Mode::Token, _) => return Err("No token was created for Cursor.".to_owned()),
    };
    let folder = cursor_folder()
        .filter(|folder| folder.is_dir())
        .ok_or("Cursor was not found: there is no .cursor folder in the profile.")?;
    let file = folder.join("mcp.json");
    let url = context.url();
    let (mut top, before) = match look(&file, &url, mode) {
        Found::New => (Map::new(), None),
        Found::Add(top, bytes) => (top, Some(bytes)),
        Found::Same => return Ok(json!({ "ok": true, "same": true })),
        Found::Taken => {
            return Err(format!(
                "{} already has another entry named {NAME}; nothing was changed.",
                file.display()
            ));
        }
        Found::Invalid(why) => {
            return Err(format!("{}: {why}; nothing was changed.", file.display()));
        }
    };
    let copies = copies_folder().ok_or("No folder for the copies (LOCALAPPDATA is not set).")?;
    fs::create_dir_all(&copies)
        .map_err(|error| format!("Cannot create {}: {error}", copies.display()))?;
    let backup = match &before {
        Some(bytes) => {
            let path = copies.join(format!("cursor-mcp-{}.json", now_ms()));
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .and_then(|mut out| {
                    out.write_all(bytes)?;
                    out.sync_all()
                })
                .map_err(|error| format!("Cannot keep a copy of the file: {error}"))?;
            Some(path.display().to_string())
        }
        None => None,
    };
    let mut entry = json!({ "url": url });
    if let Some(header) = header {
        entry["headers"] = json!({ "Authorization": header });
    }
    let servers = top
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(servers) = servers.as_object_mut() {
        servers.insert(NAME.to_owned(), entry);
    }
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(top))
        .map_err(|_| "Cannot build the new file.".to_owned())?;
    bytes.push(b'\n');
    replace(&file, &bytes).map_err(|error| format!("Cannot write {}: {error}", file.display()))?;
    let last = json!({
        "client": "cursor",
        "path": file.display().to_string(),
        "backup": backup,
        "created": before.is_none(),
        "written": mark(&bytes),
        "token_id": token_id,
        "at_ms": now_ms().to_string(),
    });
    let _ = fs::write(copies.join("last.json"), last.to_string());
    Ok(json!({ "ok": true, "path": file.display().to_string(), "backup": last["backup"] }))
}

/// "Undo": the file as it was before the last write, a created file removed (FR-7). Answers the id
/// of the token to revoke, if one was created.
pub fn undo() -> Result<Value, String> {
    let last_file = last_path().ok_or("Nothing to undo.")?;
    let last: Value = fs::read(&last_file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or("Nothing to undo.")?;
    let file = PathBuf::from(last["path"].as_str().ok_or("Nothing to undo.")?);
    let now = fs::read(&file).map_err(|_| {
        format!(
            "{} is not there any more; nothing was changed.",
            file.display()
        )
    })?;
    if Some(mark(&now).as_str()) != last["written"].as_str() {
        return Err(format!(
            "{} was changed after the write; nothing was undone.",
            file.display()
        ));
    }
    if last["created"].as_bool() == Some(true) {
        fs::remove_file(&file)
            .map_err(|error| format!("Cannot remove {}: {error}", file.display()))?;
    } else {
        let backup = last["backup"].as_str().ok_or("The copy is missing.")?;
        let bytes =
            fs::read(backup).map_err(|error| format!("Cannot read the copy {backup}: {error}"))?;
        replace(&file, &bytes)
            .map_err(|error| format!("Cannot write {}: {error}", file.display()))?;
    }
    let _ = fs::rename(
        &last_file,
        last_file.with_file_name(format!("undone-{}.json", now_ms())),
    );
    Ok(json!({ "ok": true, "path": file.display().to_string(), "token_id": last["token_id"] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_differ_and_hold() {
        assert_eq!(mark(b"{}"), mark(b"{}"));
        assert_ne!(mark(b"{}"), mark(b"{ }"));
    }

    #[test]
    fn ours_needs_the_same_shape() {
        let url = "http://127.0.0.1:3000/mcp";
        assert!(ours(&json!({ "url": url }), url, Mode::OAuth));
        assert!(!ours(&json!({ "url": url, "x": 1 }), url, Mode::OAuth));
        assert!(ours(
            &json!({ "url": url, "headers": { "Authorization": "Bearer mt_abc" } }),
            url,
            Mode::Token
        ));
        assert!(!ours(&json!({ "url": url }), url, Mode::Token));
    }
}
