//! The settings file: created with defaults, read, checked and saved by the rules and with the error
//! texts recorded in tests/shell/golden (SPEC-012 FR-6).

use crate::{dotenv, ids, js, winpath};
use mcp_terminal_handles::secret;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};

/// Must match the server's acknowledgement phrase for `AUTH_METHODS=none`.
pub const NO_AUTH_ACK: &str = "I_UNDERSTAND_ANYONE_CAN_CONTROL_THIS_PC";
pub const TUNNEL_PROVIDERS: [&str; 5] = ["none", "ngrok", "tuna", "cloudflare", "localtunnel"];
const UNREADABLE: &str =
    "Unable to read local configuration. Check the provider name and file permissions.";

/// The keys a save writes, in the order of the file.
const SAVED: [&str; 30] = [
    "MCP_API_KEY",
    "AUTH_METHODS",
    "BASIC_AUTH_USER",
    "BASIC_AUTH_PASSWORD",
    "ALLOW_NO_AUTH",
    "PORT",
    "HOST",
    "ALLOWED_HOSTS",
    "TUNNEL_PROVIDER",
    "TUNA_EXECUTABLE",
    "TUNA_API_KEY",
    "TUNA_SUBDOMAIN",
    "CLOUDFLARED_EXECUTABLE",
    "CLOUDFLARE_MODE",
    "CLOUDFLARE_TUNNEL_TOKEN",
    "CLOUDFLARE_PUBLIC_URL",
    "LOCALTUNNEL_EXECUTABLE",
    "LOCALTUNNEL_SUBDOMAIN",
    "NGROK_ENABLED",
    "NGROK_AUTHTOKEN",
    "NGROK_DOMAIN",
    "FULL_ACCESS",
    "FILES_ROOT",
    "COMMAND_TIMEOUT_MS",
    "MAX_OUTPUT_BYTES",
    "MAX_FILE_BYTES",
    "DISABLED_TOOLS",
    "SWARM",
    "SUBAGENTS",
    "ACCESS_TOKENS",
];

/// SPEC-015, third slice: the settings that may be sealed with DPAPI.
const SECRETS: [&str; 6] = [
    "MCP_API_KEY",
    "BASIC_AUTH_PASSWORD",
    "TUNA_API_KEY",
    "CLOUDFLARE_TUNNEL_TOKEN",
    "NGROK_AUTHTOKEN",
    "NGROK_TOKEN",
];

/// What differs between the working application and the pilot of the shell: the default port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub port: u16,
}

impl Profile {
    /// The defaults of the working application, which the recorded answers were made with (SPEC-025 FR-4).
    pub const DEFAULT: Profile = Profile { port: 3100 };
    /// The pilot never takes the port of the working application.
    pub const PILOT: Profile = Profile { port: 31100 };

    fn allowed_hosts(self) -> String {
        format!("localhost:{0};127.0.0.1:{0}", self.port)
    }
}

pub type Config = BTreeMap<String, String>;

pub fn env_path(folder: &str) -> String {
    winpath::join(folder, ".env")
}

/// Creates the settings file with a fresh key and the workspace folder when there is none.
pub fn ensure_env(folder: &str, profile: Profile) -> io::Result<()> {
    let path = env_path(folder);
    if fs::metadata(&path).is_ok() {
        return Ok(());
    }
    fs::create_dir_all(folder)?;
    let workspace = winpath::join(folder, "workspace");
    fs::create_dir_all(&workspace)?;
    let lines = [
        format!("MCP_API_KEY={}", ids::hex_key()),
        format!("PORT={}", profile.port),
        "HOST=127.0.0.1".to_owned(),
        format!("ALLOWED_HOSTS={}", profile.allowed_hosts()),
        "NGROK_ENABLED=false".to_owned(),
        "NGROK_AUTHTOKEN=".to_owned(),
        "NGROK_DOMAIN=".to_owned(),
        "FULL_ACCESS=false".to_owned(),
        format!("FILES_ROOT={workspace}"),
        "COMMAND_TIMEOUT_MS=120000".to_owned(),
        "MAX_OUTPUT_BYTES=1048576".to_owned(),
        "MAX_FILE_BYTES=10485760".to_owned(),
    ];
    // Two requests at once must not overwrite a key that was just made.
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => file.write_all((lines.join("\n") + "\n").as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn defaults(folder: &str, profile: Profile) -> Config {
    let text = |value: &str| value.to_owned();
    [
        ("PORT", profile.port.to_string()),
        ("HOST", text("127.0.0.1")),
        ("MCP_API_KEY", text("")),
        ("AUTH_METHODS", text("bearer")),
        ("BASIC_AUTH_USER", text("")),
        ("BASIC_AUTH_PASSWORD", text("")),
        ("ALLOW_NO_AUTH", text("")),
        ("FULL_ACCESS", text("false")),
        ("FILES_ROOT", winpath::join(folder, "workspace")),
        ("TUNNEL_PROVIDER", text("none")),
        ("TUNA_EXECUTABLE", text("")),
        ("TUNA_API_KEY", text("")),
        ("TUNA_SUBDOMAIN", text("")),
        ("CLOUDFLARED_EXECUTABLE", text("")),
        ("CLOUDFLARE_MODE", text("quick")),
        ("CLOUDFLARE_TUNNEL_TOKEN", text("")),
        ("CLOUDFLARE_PUBLIC_URL", text("")),
        ("LOCALTUNNEL_EXECUTABLE", text("")),
        ("LOCALTUNNEL_SUBDOMAIN", text("")),
        ("NGROK_ENABLED", text("false")),
        ("NGROK_AUTHTOKEN", text("")),
        ("NGROK_DOMAIN", text("")),
        ("ALLOWED_HOSTS", profile.allowed_hosts()),
        ("COMMAND_TIMEOUT_MS", text("120000")),
        ("MAX_OUTPUT_BYTES", text("1048576")),
        ("MAX_FILE_BYTES", text("10485760")),
        ("DISABLED_TOOLS", text("")),
        ("SWARM", text("off")),
        ("SUBAGENTS", text("off")),
        ("ACCESS_TOKENS", text("off")),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value))
    .collect()
}

/// The settings as the window shows them: the defaults, then what the file says.
pub fn read(folder: &str, profile: Profile) -> Result<Config, String> {
    read_with(folder, profile, true)
}

/// As `read`; with `open` the sealed secrets are opened (SPEC-015, third slice), a save keeps them.
fn read_with(folder: &str, profile: Profile, open: bool) -> Result<Config, String> {
    ensure_env(folder, profile).map_err(|error| error.to_string())?;
    let mut config = defaults(folder, profile);
    let bytes = match fs::read(env_path(folder)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(config),
        Err(_) => return Err(UNREADABLE.to_owned()),
    };
    let parsed = dotenv::parse(&String::from_utf8_lossy(&bytes));
    let given = |key: &str| parsed.get(key).map_or("", String::as_str);
    let requested = js::trim(given("TUNNEL_PROVIDER")).to_lowercase();
    if !requested.is_empty() && !TUNNEL_PROVIDERS.contains(&requested.as_str()) {
        return Err(UNREADABLE.to_owned());
    }
    let provider = match requested.as_str() {
        "" if given("NGROK_ENABLED").eq_ignore_ascii_case("true") => "ngrok".to_owned(),
        "" => "none".to_owned(),
        _ => requested,
    };
    let token = [given("NGROK_AUTHTOKEN"), given("NGROK_TOKEN")]
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or("")
        .to_owned();
    let mode = if given("CLOUDFLARE_MODE") == "named" {
        "named"
    } else {
        "quick"
    }
    .to_owned();
    config.extend(parsed.clone());
    config.insert(
        "NGROK_ENABLED".to_owned(),
        if provider == "ngrok" { "true" } else { "false" }.to_owned(),
    );
    config.insert("TUNNEL_PROVIDER".to_owned(), provider);
    config.insert("NGROK_AUTHTOKEN".to_owned(), token);
    config.insert("CLOUDFLARE_MODE".to_owned(), mode);
    // A secret sealed for another user or computer is a refusal, never a plain fallback.
    for key in SECRETS.iter().filter(|_| open) {
        if let Some(value) = config.get(*key).filter(|v| secret::is_sealed(v)) {
            let plain = secret::open(value).map_err(|_| {
                format!("{key} is sealed for another Windows user or computer (DPAPI). Enter it again in the settings.")
            })?;
            config.insert((*key).to_owned(), plain);
        }
    }
    Ok(config)
}

/// SPEC-015, third slice: the owner's explicit step. Every plain secret of the file is sealed with
/// DPAPI for this Windows user; a copy of the old file is kept beside it first. How many were sealed.
pub fn seal_secrets(folder: &str) -> Result<usize, String> {
    let path = env_path(folder);
    let existing = fs::read(&path).map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&existing).into_owned();
    let mut count = 0;
    let mut out = Vec::new();
    for piece in text.split('\n') {
        let (line, cr) = match piece.strip_suffix('\r') {
            Some(line) => (line, "\r"),
            None => (piece, ""),
        };
        let plain = key_of(line)
            .filter(|key| SECRETS.contains(key))
            .and_then(|key| {
                let value = dotenv::parse(line).get(key).cloned()?;
                (!value.is_empty() && !secret::is_sealed(&value)).then(|| (key.to_owned(), value))
            });
        match plain {
            Some((key, value)) => {
                let sealed = secret::seal(&value)
                    .map_err(|error| format!("{key} cannot be sealed: {error}"))?;
                out.push(format!("{key}={sealed}{cr}"));
                count += 1;
            }
            None => out.push(format!("{line}{cr}")),
        }
    }
    if count == 0 {
        return Ok(0);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    fs::write(format!("{path}.bak-{stamp}"), &existing).map_err(|error| error.to_string())?;
    let tmp = format!("{path}.tmp");
    fs::write(&tmp, out.join("\n"))
        .and_then(|()| fs::rename(&tmp, &path))
        .map_err(|error| error.to_string())?;
    Ok(count)
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `text.split(/[;,\s]+/)` without the empty pieces, in lower case, joined by semicolons.
fn names(text: &str) -> String {
    let parts: Vec<String> = text
        .split(|c: char| c == ';' || c == ',' || js::is_space(c))
        .filter(|part| !part.is_empty())
        .map(str::to_lowercase)
        .collect();
    parts.join(";")
}

/// `/^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=/`: the key a line of the file sets, if it sets one.
fn key_of(line: &str) -> Option<&str> {
    let line = line.trim_start_matches(js::is_space);
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(line.len());
    let key = &line[..end];
    let starts_well = key.chars().next().is_some_and(|c| !c.is_ascii_digit());
    (starts_well
        && line[end..]
            .trim_start_matches(js::is_space)
            .starts_with('='))
    .then_some(key)
}

fn fail<T>(message: &str) -> Result<T, String> {
    Err(message.to_owned())
}

/// Checks the change against the current settings and writes the file. Lines the window does not
/// own, and comments, stay.
pub fn save(folder: &str, profile: Profile, change: &Map<String, Value>) -> Result<(), String> {
    ensure_env(folder, profile).map_err(|error| error.to_string())?;
    let current = read_with(folder, profile, false)?;
    let mut merged: BTreeMap<String, Value> = current
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    merged.extend(
        change
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    if current.keys().any(|key| !merged[key].is_string()) {
        return fail("Settings must contain text values only");
    }
    // Every text value, known or not: a line break in any of them refuses the save.
    let mut text: BTreeMap<String, String> = merged
        .into_iter()
        .filter_map(|(key, value)| value.as_str().map(|value| (key, value.to_owned())))
        .collect();
    let get =
        |text: &BTreeMap<String, String>, key: &str| text.get(key).cloned().unwrap_or_default();
    let set = |text: &mut BTreeMap<String, String>, key: &str, value: String| {
        text.insert(key.to_owned(), value);
    };

    let mut methods = names(&get(&text, "AUTH_METHODS"));
    if methods.is_empty() {
        methods = "bearer".to_owned();
    }
    set(&mut text, "AUTH_METHODS", methods.clone());
    let has = |name: &str| methods.split(';').any(|method| method == name);
    if methods
        .split(';')
        .any(|method| !["bearer", "query", "basic", "none"].contains(&method))
    {
        return fail("Unknown authentication method");
    }
    if (has("bearer") || has("query")) && js::len(&get(&text, "MCP_API_KEY")) < 32 {
        return fail("MCP Bearer key must contain at least 32 characters");
    }
    let user = get(&text, "BASIC_AUTH_USER");
    if has("basic") && (js::trim(&user).is_empty() || user.contains(':')) {
        return fail("Basic authentication needs a login without ':'");
    }
    if has("basic") && js::len(&get(&text, "BASIC_AUTH_PASSWORD")) < 12 {
        return fail("Basic authentication password must contain at least 12 characters");
    }
    // Without "none" the acknowledgement is cleared, so turning it back on always asks again.
    if !has("none") {
        set(&mut text, "ALLOW_NO_AUTH", String::new());
    } else if get(&text, "ALLOW_NO_AUTH") != NO_AUTH_ACK {
        return fail("Turning authentication off needs the risk confirmation");
    }
    let port = get(&text, "PORT");
    let significant = port.trim_start_matches('0');
    if !digits(&port)
        || significant.is_empty()
        || significant.len() > 5
        || !significant.parse::<u32>().is_ok_and(|port| port <= 65535)
    {
        return fail("Port must be between 1 and 65535");
    }
    for key in ["COMMAND_TIMEOUT_MS", "MAX_OUTPUT_BYTES", "MAX_FILE_BYTES"] {
        let limit = get(&text, key);
        if !digits(&limit) || limit.trim_start_matches('0').is_empty() {
            return fail("Server limits must be positive integers");
        }
    }
    if !["quick", "named"].contains(&get(&text, "CLOUDFLARE_MODE").as_str()) {
        return fail("Invalid Cloudflare mode");
    }
    let provider = get(&text, "TUNNEL_PROVIDER");
    if !TUNNEL_PROVIDERS.contains(&provider.as_str()) {
        return fail("Invalid tunnel provider");
    }
    set(
        &mut text,
        "NGROK_ENABLED",
        if provider == "ngrok" { "true" } else { "false" }.to_owned(),
    );
    if text.values().any(|value| value.contains(['\r', '\n'])) {
        return fail("Settings cannot contain line breaks");
    }
    if get(&text, "ALLOWED_HOSTS")
        .split(';')
        .any(|host| js::trim(host) == "*")
    {
        return fail("Use specific allowed Host names, not a global wildcard");
    }
    if get(&text, "FULL_ACCESS").is_empty() {
        set(&mut text, "FULL_ACCESS", "false".to_owned());
    }
    if !["true", "false"].contains(&get(&text, "FULL_ACCESS").as_str()) {
        return fail("Full access must be true or false");
    }
    let root = get(&text, "FILES_ROOT");
    if !js::trim(&root).is_empty() && winpath::is_root_here(js::trim(&root)) {
        return fail("Files root cannot be a drive or filesystem root");
    }
    let disabled = names(&get(&text, "DISABLED_TOOLS"));
    if !disabled.bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b';'
    }) {
        return fail("Disabled tools must be tool names separated by semicolons");
    }
    set(&mut text, "DISABLED_TOOLS", disabled);
    // SPEC-021-rooms-2 FR-10: the agent rooms are off unless the owner turns them on.
    let swarm = js::trim(&get(&text, "SWARM")).to_lowercase();
    let swarm = if swarm.is_empty() {
        "off".to_owned()
    } else {
        swarm
    };
    if swarm != "on" && swarm != "off" {
        return fail("Swarm must be on or off");
    }
    set(&mut text, "SWARM", swarm);
    // SPEC-022 FR-1: the subagents by API are off unless the owner turns them on.
    let subagents = js::trim(&get(&text, "SUBAGENTS")).to_lowercase();
    let subagents = if subagents.is_empty() {
        "off".to_owned()
    } else {
        subagents
    };
    if subagents != "on" && subagents != "off" {
        return fail("Subagents must be on or off");
    }
    set(&mut text, "SUBAGENTS", subagents);
    // The rooms need the named tokens; the panel writes both settings together.
    let tokens = js::trim(&get(&text, "ACCESS_TOKENS")).to_lowercase();
    let tokens = if tokens.is_empty() {
        "off".to_owned()
    } else {
        tokens
    };
    if tokens != "on" && tokens != "off" {
        return fail("Access tokens must be on or off");
    }
    set(&mut text, "ACCESS_TOKENS", tokens);

    // A value is written in quotes, so that #, spaces and Windows paths survive the next read.
    let mut written = Vec::with_capacity(SAVED.len());
    for key in SAVED {
        let mut value = get(&text, key);
        // A secret that was sealed stays sealed when it is changed (SPEC-015, third slice).
        if SECRETS.contains(&key)
            && !value.is_empty()
            && !secret::is_sealed(&value)
            && current.get(key).is_some_and(|v| secret::is_sealed(v))
        {
            value =
                secret::seal(&value).map_err(|error| format!("{key} cannot be sealed: {error}"))?;
        }
        let Some(quote) = ['\'', '`', '"']
            .into_iter()
            .find(|quote| !value.contains(*quote))
        else {
            return fail("A setting contains an unsupported combination of quotes");
        };
        written.push(format!("{key}={quote}{value}{quote}"));
    }
    let path = env_path(folder);
    let existing =
        String::from_utf8_lossy(&fs::read(&path).map_err(|error| error.to_string())?).into_owned();
    // `existing.split(/\r?\n/)`: a carriage return goes only together with its line feed.
    let pieces: Vec<&str> = existing.split('\n').collect();
    let last = pieces.len() - 1;
    let mut lines: Vec<&str> = pieces
        .iter()
        .enumerate()
        .map(|(index, piece)| {
            if index < last {
                piece.strip_suffix('\r').unwrap_or(piece)
            } else {
                piece
            }
        })
        .filter(|line| key_of(line).is_none_or(|key| !SAVED.contains(&key)))
        .collect();
    lines.extend(written.iter().map(String::as_str));
    let content = lines.join("\n");
    fs::write(&path, format!("{}\n", content.trim_start_matches('\n')))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_split_lowered_and_joined() {
        assert_eq!(names(" Bearer, query "), "bearer;query");
        assert_eq!(
            names("File_Read, terminal_execute;;"),
            "file_read;terminal_execute"
        );
        assert_eq!(names(" ; "), "");
    }

    #[test]
    fn the_key_of_a_line() {
        assert_eq!(key_of("  PORT = 1"), Some("PORT"));
        assert_eq!(key_of("# PORT=1"), None);
        assert_eq!(key_of("1PORT=1"), None);
        assert_eq!(key_of("dotted.name=1"), None);
        assert_eq!(key_of("export PORT=1"), None);
    }

    #[test]
    fn subagents_are_off_until_the_owner_turns_them_on_and_take_only_on_or_off() {
        let dir = std::env::temp_dir().join(format!("mcp-shell-subagents-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let folder = dir.to_string_lossy().into_owned();
        let now = || read(&folder, Profile::PILOT).unwrap()["SUBAGENTS"].clone();
        assert_eq!(now(), "off");
        let change = |value: &str| {
            let mut map = Map::new();
            map.insert("SUBAGENTS".to_owned(), Value::String(value.to_owned()));
            map
        };
        save(&folder, Profile::PILOT, &change(" ON ")).unwrap();
        assert_eq!(now(), "on");
        assert!(save(&folder, Profile::PILOT, &change("maybe")).is_err());
        assert_eq!(now(), "on", "a refused value changes nothing");
        save(&folder, Profile::PILOT, &change("")).unwrap();
        assert_eq!(now(), "off");
        let _ = fs::remove_dir_all(&dir);
    }
}
