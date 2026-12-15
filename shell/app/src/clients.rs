//! SPEC-017: an MCP client's own settings file gets an entry for this server, and only when the
//! owner presses the button. First slice: Cursor; second slice: Claude Code, VS Code and Codex CLI.
//! Strict JSON (or TOML for Codex), a byte copy before each write, a temporary file and a rename,
//! and an undo of the last write per client. The secret of a token never reaches a log or an error.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The name of the entry in the client's file.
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

/// The clients the card knows, in its order (second slice, owner's decision 14.12).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Client {
    Cursor,
    ClaudeCode,
    VsCode,
    Codex,
}

pub const CLIENTS: [Client; 4] = [
    Client::Cursor,
    Client::ClaudeCode,
    Client::VsCode,
    Client::Codex,
];

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

impl Client {
    pub fn parse(id: &str) -> Option<Self> {
        CLIENTS.into_iter().find(|client| client.id() == id)
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Cursor => "cursor",
            Self::ClaudeCode => "claude-code",
            Self::VsCode => "vscode",
            Self::Codex => "codex",
        }
    }
    /// The name of the token made for it, and how the card calls it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Cursor => "Cursor",
            Self::ClaudeCode => "Claude Code",
            Self::VsCode => "VS Code",
            Self::Codex => "Codex",
        }
    }
    /// The folder that shows the client is there, and the file in it. A debug build may point the
    /// folder elsewhere for the checks.
    fn place(self) -> Option<(PathBuf, PathBuf)> {
        let (key, folder) = match self {
            Self::Cursor => ("MCP_CURSOR_DIR", home().map(|h| h.join(".cursor"))),
            // `~/.claude.json`, or inside CLAUDE_CONFIG_DIR when it is set.
            Self::ClaudeCode => (
                "MCP_CLAUDE_DIR",
                std::env::var_os("CLAUDE_CONFIG_DIR")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .or_else(home),
            ),
            Self::VsCode => (
                "MCP_VSCODE_DIR",
                std::env::var_os("APPDATA")
                    .filter(|value| !value.is_empty())
                    .map(|base| PathBuf::from(base).join("Code").join("User")),
            ),
            Self::Codex => ("MCP_CODEX_DIR", home().map(|h| h.join(".codex"))),
        };
        let folder = overridden(key).or(folder)?;
        let file = folder.join(match self {
            Self::Cursor | Self::VsCode => "mcp.json",
            Self::ClaudeCode => ".claude.json",
            Self::Codex => "config.toml",
        });
        Some((folder, file))
    }
    /// Whether the client is installed: its folder, or for Claude Code its file, is there.
    fn present(self, folder: &Path, file: &Path) -> bool {
        match self {
            Self::ClaudeCode => file.is_file(),
            _ => folder.is_dir(),
        }
    }
    /// The key of the servers' object in a JSON file.
    fn key(self) -> &'static str {
        match self {
            Self::VsCode => "servers",
            _ => "mcpServers",
        }
    }
    /// Claude Code and VS Code need `"type": "http"` beside the address.
    fn typed(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::VsCode)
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
    /// No file yet.
    New,
    /// A file we can add our entry to, with its bytes.
    Add(Vec<u8>),
    /// Our entry is there already, as we would write it.
    Same,
    /// Another entry has our name.
    Taken,
    /// Broken JSON or TOML, comments in JSON, or another shape.
    Invalid(String),
}

fn bearer(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.starts_with("Bearer mt_"))
}

/// Our JSON entry: `url` (and `"type": "http"` where needed), plus the header with a token.
fn ours_json(client: Client, entry: &Value, url: &str, mode: Mode) -> bool {
    let Some(fields) = entry.as_object() else {
        return false;
    };
    if fields.get("url").and_then(Value::as_str) != Some(url) {
        return false;
    }
    let typed = usize::from(client.typed());
    if client.typed() && fields.get("type").and_then(Value::as_str) != Some("http") {
        return false;
    }
    match mode {
        Mode::OAuth => fields.len() == 1 + typed,
        Mode::Token => {
            fields.len() == 2 + typed
                && bearer(
                    fields["headers"]
                        .as_object()
                        .filter(|headers| headers.len() == 1)
                        .and_then(|headers| headers.get("Authorization"))
                        .and_then(Value::as_str),
                )
        }
        Mode::Off => false,
    }
}

fn ours_toml(entry: &toml_edit::Item, url: &str, mode: Mode) -> bool {
    let Some(table) = entry.as_table_like() else {
        return false;
    };
    if table.get("url").and_then(toml_edit::Item::as_str) != Some(url) {
        return false;
    }
    match mode {
        Mode::OAuth => table.len() == 1,
        Mode::Token => {
            table.len() == 2
                && table
                    .get("http_headers")
                    .and_then(toml_edit::Item::as_table_like)
                    .filter(|headers| headers.len() == 1)
                    .and_then(|headers| headers.get("Authorization"))
                    .is_some_and(|value| bearer(value.as_str()))
        }
        Mode::Off => false,
    }
}

fn read(file: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read the file: {error}")),
    }
}

fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

fn look(client: Client, file: &Path, url: &str, mode: Mode) -> Found {
    let bytes = match read(file) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Found::New,
        Err(why) => return Found::Invalid(why),
    };
    if client == Client::Codex {
        let Ok(doc) = std::str::from_utf8(without_bom(&bytes))
            .map_err(|_| ())
            .and_then(|text| text.parse::<toml_edit::DocumentMut>().map_err(|_| ()))
        else {
            return Found::Invalid("not valid TOML".to_owned());
        };
        return match doc.get("mcp_servers") {
            None => Found::Add(bytes),
            Some(item) if item.is_table() => match item.get(NAME) {
                None => Found::Add(bytes),
                Some(entry) if ours_toml(entry, url, mode) => Found::Same,
                Some(_) => Found::Taken,
            },
            Some(_) => Found::Invalid("mcp_servers is not a table".to_owned()),
        };
    }
    let Ok(Value::Object(top)) = serde_json::from_slice::<Value>(without_bom(&bytes)) else {
        return Found::Invalid(
            "not strict JSON with an object at the top (comments are not taken)".to_owned(),
        );
    };
    match top.get(client.key()) {
        None => Found::Add(bytes),
        Some(Value::Object(servers)) => match servers.get(NAME) {
            None => Found::Add(bytes),
            Some(entry) if ours_json(client, entry, url, mode) => Found::Same,
            Some(_) => Found::Taken,
        },
        Some(_) => Found::Invalid(format!("{} is not an object", client.key())),
    }
}

/// The new file: the old one with our entry added, everything else as it was.
fn build(
    client: Client,
    before: Option<&[u8]>,
    url: &str,
    header: Option<&str>,
) -> Result<Vec<u8>, String> {
    if client == Client::Codex {
        let text = before
            .map(|bytes| String::from_utf8_lossy(without_bom(bytes)).into_owned())
            .unwrap_or_default();
        let mut doc = text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|_| "Cannot read config.toml.".to_owned())?;
        let servers = doc
            .entry("mcp_servers")
            .or_insert(toml_edit::table())
            .as_table_mut()
            .ok_or("mcp_servers is not a table.")?;
        servers.set_implicit(true);
        let mut entry = toml_edit::Table::new();
        entry["url"] = toml_edit::value(url);
        if let Some(header) = header {
            let mut headers = toml_edit::InlineTable::new();
            headers.insert("Authorization", header.into());
            entry["http_headers"] = toml_edit::value(headers);
        }
        servers[NAME] = toml_edit::Item::Table(entry);
        return Ok(doc.to_string().into_bytes());
    }
    let mut top = match before {
        Some(bytes) => match serde_json::from_slice::<Value>(without_bom(bytes)) {
            Ok(Value::Object(top)) => top,
            _ => return Err("Cannot read the file.".to_owned()),
        },
        None => Map::new(),
    };
    let mut entry = Map::new();
    if client.typed() {
        entry.insert("type".to_owned(), json!("http"));
    }
    entry.insert("url".to_owned(), json!(url));
    if let Some(header) = header {
        entry.insert("headers".to_owned(), json!({ "Authorization": header }));
    }
    let servers = top
        .entry(client.key())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(servers) = servers.as_object_mut() {
        servers.insert(NAME.to_owned(), Value::Object(entry));
    }
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(top))
        .map_err(|_| "Cannot build the new file.".to_owned())?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// What the shell knows: the server's state and port, and the `.env` it was started with.
pub struct Context {
    pub running: bool,
    pub port: u64,
    pub env: BTreeMap<String, String>,
    /// The public address of the running tunnel, if there is one (third slice).
    pub tunnel: Option<String>,
}

impl Context {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }
}

fn last_path(client: Client) -> Option<PathBuf> {
    copies_folder().map(|folder| match client {
        // The first slice kept Cursor's record under this name.
        Client::Cursor => folder.join("last.json"),
        other => folder.join(format!("last-{}.json", other.id())),
    })
}

fn state(client: Client, context: &Context, mode: Mode) -> Value {
    let url = context.url();
    let place = client.place();
    let state = match &place {
        Some((folder, file)) if client.present(folder, file) => {
            match look(client, file, &url, mode) {
                Found::New => json!({ "state": "new" }),
                Found::Add(..) => json!({ "state": "add" }),
                Found::Same => json!({ "state": "same" }),
                Found::Taken => json!({ "state": "taken" }),
                Found::Invalid(why) => json!({ "state": "invalid", "message": why }),
            }
        }
        _ => json!({ "state": "missing" }),
    };
    let mut answer = json!({
        "client": client.id(),
        "title": client.title(),
        "path": place.map(|(_, file)| file.display().to_string()),
        "undo": last_path(client).is_some_and(|last| last.is_file()),
    });
    if let (Some(into), Value::Object(from)) = (answer.as_object_mut(), state) {
        into.extend(from);
    }
    answer
}

/// What the card shows before a press (FR-1..FR-5). Nothing is written.
pub fn check(context: &Context) -> Value {
    let mode = Mode::of(&context.env);
    json!({
        "running": context.running,
        "url": context.url(),
        "mode": mode.word(),
        "clients": CLIENTS.iter().map(|client| state(*client, context, mode)).collect::<Vec<_>>(),
    })
}

/// Third slice: the last address the card gave for Claude Desktop, to tell when the tunnel changed it.
fn desktop_last() -> Option<PathBuf> {
    copies_folder().map(|folder| folder.join("last-claude-desktop-url.txt"))
}

/// Third slice (owner's decision 15.12): Claude Desktop through a tunnel, as a custom connector of
/// its own settings. Its file is never written. What is missing, the address and the steps.
pub fn desktop(context: &Context) -> Value {
    let on = |key: &str| {
        context
            .env
            .get(key)
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("on"))
    };
    let given = |key: &str| {
        context
            .env
            .get(key)
            .map(|value| value.trim().to_owned())
            .unwrap_or_default()
    };
    let base = context
        .tunnel
        .as_deref()
        .map(str::trim)
        .filter(|url| url.starts_with("https://") && !url.contains(['"', ' ']))
        .map(|url| url.trim_end_matches('/').to_owned());
    let mut missing = Vec::new();
    if !context.running {
        missing.push("server");
    }
    if base.is_none() {
        missing.push("tunnel");
    }
    if !(on("OAUTH") && on("ACCESS_TOKENS")) {
        missing.push("oauth");
    }
    if !on("APPROVALS") {
        missing.push("approvals");
    }
    // A quick tunnel gets a new address on every start; a connector then has to be added again.
    let stable = match given("TUNNEL_PROVIDER").to_ascii_lowercase().as_str() {
        "ngrok" => !given("NGROK_DOMAIN").is_empty(),
        "cloudflare" => {
            given("CLOUDFLARE_MODE") == "named" && !given("CLOUDFLARE_PUBLIC_URL").is_empty()
        }
        "tuna" => !given("TUNA_SUBDOMAIN").is_empty(),
        "localtunnel" => !given("LOCALTUNNEL_SUBDOMAIN").is_empty(),
        _ => false,
    };
    let url = base.as_ref().map(|base| format!("{base}/mcp"));
    let previous = desktop_last()
        .and_then(|file| fs::read_to_string(file).ok())
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    let changed = matches!((&previous, &url), (Some(before), Some(now)) if before != now);
    json!({
        "ready": missing.is_empty(),
        "missing": missing,
        "url": url,
        "check": base.map(|base| format!("{base}/.well-known/oauth-authorization-server")),
        "stable": stable,
        "changed": changed,
        "previous": previous,
        "cimd": on("CIMD"),
    })
}

/// Third slice: the address the owner copied for Claude Desktop is remembered.
pub fn desktop_seen(url: &str) -> Result<(), String> {
    if !url.starts_with("https://")
        || url.len() > 2048
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("Not an https address".to_owned());
    }
    let file = desktop_last().ok_or("No folder for the shell's copies")?;
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    fs::write(file, url).map_err(|error| error.to_string())
}

/// Writes through a temporary file next to the target and a rename over it (FR-6). With `expected`,
/// the target must still hold those bytes just before the rename: a client that rewrote its file
/// meanwhile (Claude Code does) is not overwritten.
fn replace(file: &Path, bytes: &[u8], expected: Option<Option<&[u8]>>) -> Result<(), String> {
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(".mcp-terminal.tmp");
    let temporary = file.with_file_name(name);
    let written = (|| {
        let mut out = fs::File::create(&temporary)?;
        out.write_all(bytes)?;
        out.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Cannot write {}: {error}", file.display()));
    }
    if let Some(expected) = expected {
        let now = read(file).unwrap_or(None);
        if now.as_deref() != expected {
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "{} changed while it was being written (close the client and try again); nothing was changed.",
                file.display()
            ));
        }
    }
    if let Err(error) = fs::rename(&temporary, file) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Cannot write {}: {error}", file.display()));
    }
    Ok(())
}

/// The press: the entry goes into the client's file (FR-4..FR-6). `secret` is the token the window
/// has just created when the way in is a named token; it is written into the file and nowhere else.
pub fn write(
    context: &Context,
    client: Client,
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
        (Mode::Token, _) => return Err(format!("No token was created for {}.", client.title())),
    };
    let (_, file) = client
        .place()
        .filter(|(folder, file)| client.present(folder, file))
        .ok_or_else(|| format!("{} was not found on this PC.", client.title()))?;
    let url = context.url();
    let before = match look(client, &file, &url, mode) {
        Found::New => None,
        Found::Add(bytes) => Some(bytes),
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
    let bytes = build(client, before.as_deref(), &url, header.as_deref())?;
    let copies = copies_folder().ok_or("No folder for the copies (LOCALAPPDATA is not set).")?;
    fs::create_dir_all(&copies)
        .map_err(|error| format!("Cannot create {}: {error}", copies.display()))?;
    let backup = match &before {
        Some(bytes) => {
            let base = file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .trim_start_matches('.')
                .to_owned();
            let path = copies.join(format!("{}-{}-{}", client.id(), now_ms(), base));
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
    let expected = (client == Client::ClaudeCode).then_some(before.as_deref());
    replace(&file, &bytes, expected)?;
    let last = json!({
        "client": client.id(),
        "path": file.display().to_string(),
        "backup": backup,
        "created": before.is_none(),
        "written": mark(&bytes),
        "token_id": token_id,
        "at_ms": now_ms().to_string(),
    });
    if let Some(last_file) = last_path(client) {
        let _ = fs::write(last_file, last.to_string());
    }
    Ok(json!({ "ok": true, "path": file.display().to_string(), "backup": last["backup"] }))
}

/// "Undo": the file as it was before the last write for this client, a created file removed (FR-7).
/// Answers the id of the token to revoke, if one was created.
pub fn undo(client: Client) -> Result<Value, String> {
    let last_file = last_path(client).ok_or("Nothing to undo.")?;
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
        let expected = (client == Client::ClaudeCode).then_some(Some(now.as_slice()));
        replace(&file, &bytes, expected)?;
    }
    let _ = fs::rename(
        &last_file,
        last_file.with_file_name(format!("undone-{}-{}.json", client.id(), now_ms())),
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
        assert!(ours_json(
            Client::Cursor,
            &json!({ "url": url }),
            url,
            Mode::OAuth
        ));
        assert!(!ours_json(
            Client::Cursor,
            &json!({ "url": url, "x": 1 }),
            url,
            Mode::OAuth
        ));
        assert!(ours_json(
            Client::Cursor,
            &json!({ "url": url, "headers": { "Authorization": "Bearer mt_abc" } }),
            url,
            Mode::Token
        ));
        assert!(!ours_json(
            Client::Cursor,
            &json!({ "url": url }),
            url,
            Mode::Token
        ));
        assert!(!ours_json(
            Client::ClaudeCode,
            &json!({ "url": url }),
            url,
            Mode::OAuth
        ));
        assert!(ours_json(
            Client::VsCode,
            &json!({ "type": "http", "url": url }),
            url,
            Mode::OAuth
        ));
    }

    #[test]
    fn codex_keeps_the_rest_of_its_file() {
        let before = b"# mine\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"x\"\n";
        let url = "http://127.0.0.1:3000/mcp";
        let after = build(Client::Codex, Some(before), url, Some("Bearer mt_abc")).unwrap();
        let text = String::from_utf8(after).unwrap();
        assert!(text.starts_with("# mine\nmodel = \"o3\"\n"));
        assert!(text.contains("[mcp_servers.other]\ncommand = \"x\""));
        let doc = text.parse::<toml_edit::DocumentMut>().unwrap();
        assert!(ours_toml(&doc["mcp_servers"][NAME], url, Mode::Token));
    }
}
