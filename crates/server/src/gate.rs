use crate::files::Files;
use crate::settings;
use crate::tunnel;
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use mcp_terminal_core::{Workspace, paths, text};
use serde_json::json;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

/// The ways in that `AUTH_METHODS` turns on. The reference checks them in this order, whatever the order
/// of the setting.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Methods {
    pub none: bool,
    pub bearer: bool,
    pub query: bool,
    pub basic: bool,
}

/// `AUTH_METHODS` as the reference reads it: split on `;`, `,` and space, any case; nothing means bearer.
pub fn methods(raw: &str) -> Result<Methods, &'static str> {
    let mut on = Methods::default();
    let mut any = false;
    for name in raw
        .split(|c: char| c == ';' || c == ',' || text::js_space(c))
        .filter(|n| !n.is_empty())
    {
        any = true;
        match name.to_lowercase().as_str() {
            "none" => on.none = true,
            "bearer" => on.bearer = true,
            "query" => on.query = true,
            "basic" => on.basic = true,
            _ => return Err("Unsupported AUTH_METHODS value. Use bearer, query, basic or none."),
        }
    }
    if !any {
        on.bearer = true;
    }
    Ok(on)
}

/// The Host values let in: exact names with their port, and `*.domain` patterns; none at all lets any in.
#[derive(Clone, Debug, Default)]
pub struct Hosts {
    exact: Vec<String>,
    suffixes: Vec<String>,
    /// The host of the tunnel while it has an address and is not let in already, as the reference adds
    /// and takes it out of its set (SPEC-011 R4c, FR-10).
    temporary: Arc<RwLock<Option<String>>>,
}

impl Hosts {
    /// `ALLOWED_HOSTS`, or `localhost:PORT;127.0.0.1:PORT` when it is not set or empty.
    pub fn read(raw: Option<&str>, port: u16) -> Hosts {
        let fallback = format!("localhost:{port};127.0.0.1:{port}");
        let raw = raw.filter(|r| !r.is_empty()).unwrap_or(&fallback);
        let mut hosts = Hosts::default();
        for entry in raw
            .split(';')
            .map(|e| e.trim_matches(text::js_space).to_lowercase())
            .filter(|e| !e.is_empty())
        {
            hosts.add(entry);
        }
        hosts
    }

    fn add(&mut self, entry: String) {
        match entry.strip_prefix('*') {
            Some(suffix) if suffix.starts_with('.') => self.suffixes.push(suffix.to_owned()),
            _ => self.exact.push(entry),
        }
    }

    /// One more entry, as the reference adds `NGROK_DOMAIN` to its set; an empty one adds nothing.
    pub fn with(mut self, entry: &str) -> Hosts {
        let entry = entry.to_lowercase();
        if !entry.is_empty() && !self.exact.contains(&entry) {
            self.add(entry);
        }
        self
    }

    /// Whether the host is in the list as it is, as `Set.has` of the reference answers.
    pub fn listed_exactly(&self, host: &str) -> bool {
        self.exact.iter().any(|e| e == host)
    }

    pub fn set_temporary(&self, host: Option<String>) {
        *self.temporary.write().unwrap_or_else(|e| e.into_inner()) = host;
    }

    fn temporary(&self) -> Option<String> {
        self.temporary
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether a Host header is let in, as the reference's `validateHost` judges it.
    pub fn allows(&self, host: &str) -> bool {
        (self.exact.is_empty() && self.suffixes.is_empty() && self.temporary().is_none())
            || self.listed(host)
    }

    /// Whether the host is named by the list or is the tunnel's, without the open door of an empty list.
    pub fn listed(&self, host: &str) -> bool {
        let host = host.to_lowercase();
        if self.exact.contains(&host) || self.temporary().as_deref() == Some(host.as_str()) {
            return true;
        }
        // Only a trailing `:digits` is taken off for a pattern.
        let name = match host.rsplit_once(':') {
            Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                name
            }
            _ => host.as_str(),
        };
        self.suffixes
            .iter()
            .any(|s| name.ends_with(s.as_str()) && name.len() > s.len())
    }
}

/// Failed attempts in the current minute, for the whole process as in the reference.
#[derive(Debug)]
struct Failures {
    since: Instant,
    count: u32,
}

const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const MOST_FAILURES: u32 = 30;

#[derive(Clone)]
pub struct Gate {
    key: Arc<str>,
    methods: Methods,
    basic: Option<Arc<(String, String)>>,
    pub hosts: Hosts,
    failures: Arc<Mutex<Failures>>,
    /// The open legacy streams, for a message that names its stream instead of carrying the key.
    streams: Option<crate::legacy::Legacy>,
    /// SPEC-015: the named tokens (`ACCESS_TOKENS=on`).
    pub access: Arc<crate::access::Access>,
    /// SPEC-015, second slice: OAuth 2.1 (`OAUTH=on`).
    pub oauth: bool,
    /// SPEC-015, third slice: client ID metadata documents (`CIMD=on`).
    pub cimd: bool,
    /// SPEC-021, first slice: rooms of agents (`SWARM=on`).
    pub swarm: bool,
    /// SPEC-022: sub-agents by API (SUBAGENTS=on).
    pub subagents: bool,
}
impl Gate {
    pub fn with_streams(mut self, streams: crate::legacy::Legacy) -> Gate {
        self.streams = Some(streams);
        self
    }
}
pub struct Settings {
    /// Where to listen: `HOST`, 127.0.0.1 when it is not set or empty.
    pub host: String,
    pub port: u16,
    pub gate: Gate,
    /// The file tools, with everything they may and may not touch.
    pub files: Files,
    /// How many legacy event streams may be open at once.
    pub streams: usize,
    /// What `/` tells about the server, as the reference tells it.
    pub root: serde_json::Value,
    /// The public tunnel of this run (FR-9).
    pub tunnel: tunnel::Config,
    /// SPEC-013: calls that change something wait for the owner (`APPROVALS=on`).
    pub approvals: bool,
}

/// The answer of `/`: the reference names the ways in, in the order of `AUTH_METHODS`.
fn root_page(raw: &str, methods: Methods) -> serde_json::Value {
    let mut labels: Vec<&str> = Vec::new();
    for name in raw
        .split(|c: char| c == ';' || c == ',' || text::js_space(c))
        .filter(|n| !n.is_empty())
    {
        let label = match name.to_lowercase().as_str() {
            "bearer" => "Bearer Token",
            "query" => "Key in URL",
            "basic" => "HTTP Basic",
            _ => "None",
        };
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    if labels.is_empty() {
        labels.push("Bearer Token");
    }
    json!({
        "name": "MCP Terminal Server",
        "status": "running",
        "protocol": "Model Context Protocol (Streamable HTTP + SSE)",
        "endpoints": {"mcp": "/mcp", "sse": "/sse", "messages": "/messages", "health": "/health"},
        "auth_required": !methods.none,
        "auth_type": labels.join(", "),
    })
}
fn value(key: &str, default: &str) -> String {
    settings::var(key).unwrap_or_else(|| default.to_owned())
}
/// A limit as the TS server reads one: `parseInt(value, 10)` when positive, otherwise the default.
pub(crate) fn positive(raw: Option<&str>, default: u64) -> u64 {
    let digits = raw.unwrap_or("").trim_start();
    let digits = digits.strip_prefix('+').unwrap_or(digits);
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    match digits[..end].parse::<u64>() {
        Ok(0) => default,
        Ok(limit) => limit,
        // Digits that do not fit: more than can ever be used, which is what TS makes of them too.
        Err(_) if end > 0 => u64::MAX,
        Err(_) => default,
    }
}
/// `MAX_SSE_SESSIONS`: how many legacy event streams may be open at once, 32 unless set.
fn stream_limit(raw: Option<&str>) -> usize {
    usize::try_from(positive(raw, 32)).unwrap_or(usize::MAX)
}
fn local_directory(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(p.components().next(),Some(Component::Prefix(x)) if matches!(x.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    p.is_absolute() && !p.components().any(|c| c == Component::ParentDir) && p.is_dir()
}
/// The working folder as text, the base of every relative setting.
fn env_cwd() -> Result<String, &'static str> {
    std::env::current_dir()
        .ok()
        .and_then(|dir| dir.into_os_string().into_string().ok())
        .ok_or("The working directory must be representable as text")
}
impl Settings {
    pub fn read() -> Result<Self, &'static str> {
        if value("MCP_CONTROL", "") != "stdio" {
            return Err("This development server requires a private desktop control pipe");
        }
        // `process.env.HOST || "127.0.0.1"`: an address that cannot be listened on fails when listening.
        let host = Some(value("HOST", ""))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "127.0.0.1".to_owned());
        // `integerEnv("PORT", 3000)`; a number past 65535 is refused by listen in TS.
        let port = u16::try_from(positive(settings::var("PORT").as_deref(), 3000))
            .map_err(|_| "PORT must be at most 65535")?;
        // `booleanEnv("FULL_ACCESS", false)`: only `true`, in any case and spacing, turns it on.
        let full_access = settings::var("FULL_ACCESS")
            .is_some_and(|v| v.trim_matches(text::js_space).eq_ignore_ascii_case("true"));
        let approvals = match settings::var("APPROVALS")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => false,
            Some("on") => true,
            Some(_) => return Err("APPROVALS must be on or off"),
        };
        // SPEC-015, third slice: a sealed secret that does not open on this computer stops the start.
        if let Some(name) = settings::unopened() {
            return Err(Box::leak(
                format!(
                    "{name} is sealed for another Windows user or computer (DPAPI); set it again"
                )
                .into_boxed_str(),
            ));
        }
        // SPEC-014: the history of the tools that change files (`HISTORY=on`).
        let history = match settings::var("HISTORY")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => None,
            Some("on") => {
                Some(crate::files::history::default_dir().ok_or("HISTORY=on needs LOCALAPPDATA")?)
            }
            Some(_) => return Err("HISTORY must be on or off"),
        };
        // SPEC-014, second slice: checkpoints of commands (`CHECKPOINTS=on`, only with `HISTORY=on`).
        let checkpoints = match settings::var("CHECKPOINTS")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => false,
            Some("on") if history.is_some() => true,
            Some("on") => return Err("CHECKPOINTS=on needs HISTORY=on"),
            Some(_) => return Err("CHECKPOINTS must be on or off"),
        };
        // SPEC-016: file_copy, fingerprints and series of edits (`TOOLS_V2=on`).
        let tools_v2 = match settings::var("TOOLS_V2")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => false,
            Some("on") => true,
            Some(_) => return Err("TOOLS_V2 must be on or off"),
        };
        // SPEC-015: named access tokens (`ACCESS_TOKENS=on`).
        let access = match settings::var("ACCESS_TOKENS")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => None,
            Some("on") => {
                Some(crate::access::default_dir().ok_or("ACCESS_TOKENS=on needs LOCALAPPDATA")?)
            }
            Some(_) => return Err("ACCESS_TOKENS must be on or off"),
        };
        // SPEC-015, second slice: OAuth 2.1 on top of the named tokens.
        let oauth = match settings::var("OAUTH")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => false,
            Some("on") if access.is_some() => true,
            Some("on") => return Err("OAUTH=on needs ACCESS_TOKENS=on"),
            Some(_) => return Err("OAUTH must be on or off"),
        };
        // SPEC-015, third slice: client ID metadata documents (`CIMD=on`, only with `OAUTH=on`).
        let cimd = match settings::var("CIMD")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => false,
            Some("on") if oauth => true,
            Some("on") => return Err("CIMD=on needs OAUTH=on"),
            Some(_) => return Err("CIMD must be on or off"),
        };
        // SPEC-021-rooms-3 FR-14: the rooms need no named tokens; chats on the owner key take their seats alone.
        let swarm = match settings::var("SWARM")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => false,
            Some("on") => true,
            Some(_) => return Err("SWARM must be on or off"),
        };
        let subagents = match settings::var("SUBAGENTS")
            .map(|v| v.trim_matches(text::js_space).to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("off") => false,
            Some("on") => true,
            Some(_) => return Err("SUBAGENTS must be on or off"),
        };
        let provider = tunnel::Provider::read(
            &value("TUNNEL_PROVIDER", ""),
            settings::var("NGROK_ENABLED").as_deref(),
        )?;
        let named_methods = value("AUTH_METHODS", "");
        let methods = methods(&named_methods)?;
        if methods.none
            && settings::var("ALLOW_NO_AUTH").as_deref()
                != Some("I_UNDERSTAND_ANYONE_CAN_CONTROL_THIS_PC")
        {
            return Err(
                "AUTH_METHODS includes none: anyone who reaches this server can run commands and read files. To allow it, also set ALLOW_NO_AUTH=I_UNDERSTAND_ANYONE_CAN_CONTROL_THIS_PC",
            );
        }
        let key = value("MCP_API_KEY", "");
        if (methods.bearer || methods.query) && key.encode_utf16().count() < 32 {
            return Err(
                "MCP_API_KEY must contain at least 32 characters. Generate one with: npm run token",
            );
        }
        let basic = if methods.basic {
            let user = value("BASIC_AUTH_USER", "")
                .trim_matches(text::js_space)
                .to_owned();
            if user.is_empty() || user.contains(':') {
                return Err("Basic authentication needs BASIC_AUTH_USER (without ':').");
            }
            let password = value("BASIC_AUTH_PASSWORD", "");
            if password.encode_utf16().count() < 12 {
                return Err(
                    "Basic authentication needs a BASIC_AUTH_PASSWORD of at least 12 characters.",
                );
            }
            Some(Arc::new((user, password)))
        } else {
            None
        };
        // `path.resolve(FILES_ROOT || cwd/workspace)`, made when missing, as the reference does at start.
        let cwd = env_cwd()?;
        let named_root = value("FILES_ROOT", "");
        let root = if named_root.is_empty() {
            paths::resolve(&["workspace"], &cwd)
        } else {
            paths::resolve(&[&named_root], &cwd)
        };
        let _ = fs::create_dir_all(&root);
        if !local_directory(Path::new(&root)) {
            return Err("FILES_ROOT must name an existing absolute local directory");
        }
        // Match path.resolve for this absolute, parent-free subset. Do not canonicalize:
        // Windows junction/8.3 spellings reported by the launcher belong in the reply.
        let root = Path::new(&root)
            .components()
            .collect::<PathBuf>()
            .into_os_string()
            .into_string()
            .map_err(|_| "FILES_ROOT must be representable as text")?;
        let tunnel = tunnel::Config::read(provider, &host, port, &key);
        let hosts = Hosts::read(settings::var("ALLOWED_HOSTS").as_deref(), port)
            .with(tunnel.ngrok_domain());
        // Protect literal values in the only user-controlled output. Do not read an env file or log these values.
        let mut other: Vec<String> = [
            "NGROK_AUTHTOKEN",
            "NGROK_TOKEN",
            "NGROK_API_KEY",
            "TUNA_API_KEY",
            "CLOUDFLARE_TUNNEL_TOKEN",
            "TUNNEL_TOKEN",
        ]
        .iter()
        .filter_map(|k| settings::var(k))
        .map(|s| s.trim().to_owned())
        .collect();
        if let Some(v) = settings::var("BASIC_AUTH_PASSWORD") {
            other.push(v)
        }
        let mut private: Vec<&str> = other.iter().map(String::as_str).collect();
        if !key.is_empty() {
            private.push(&key);
        }
        let workspace = Workspace::new(&root, &value("DISABLED_TOOLS", ""), &private);
        // What belongs to the server itself. The environment file is located, never read.
        let home = cwd;
        let named = |key: &str| value(key, "").trim_matches(text::js_space).to_owned();
        // The folders of the history, of the tokens and of the rooms are closed to the tools like
        // server configuration. The rooms' is closed whatever SWARM says: what an earlier run kept
        // stays there (SPEC-021-rooms-2 FR-3).
        let mut protected = value("PROTECTED_PATHS", "");
        let rooms = crate::room_store::default_dir();
        for dir in history.iter().chain(access.iter()).chain(rooms.iter()) {
            protected = format!("{protected};{}", dir.display());
        }
        let files = Files::new(
            workspace,
            home,
            &named("DOTENV_PATH"),
            &named("AUDIT_LOG_FILE"),
            &protected,
            positive(settings::var("MAX_FILE_BYTES").as_deref(), 10_485_760),
        )
        .with_full_access(full_access)
        .with_tools_v2(tools_v2)
        .with_history(match history {
            Some(dir) => crate::files::History::open(dir)
                .map_err(|_| "The history folder cannot be made")?
                .with_checkpoints(checkpoints),
            None => crate::files::History::off(),
        });
        Ok(Self {
            host,
            port,
            gate: Gate {
                key: Arc::from(key),
                methods,
                basic,
                hosts,
                failures: Arc::new(Mutex::new(Failures {
                    since: Instant::now(),
                    count: 0,
                })),
                streams: None,
                access: match access {
                    Some(dir) => crate::access::Access::open(dir)?,
                    None => crate::access::Access::off(),
                },
                oauth,
                cimd,
                swarm,
                subagents,
            },
            files,
            streams: stream_limit(settings::var("MAX_SSE_SESSIONS").as_deref()),
            root: root_page(&named_methods, methods),
            tunnel,
            approvals,
        })
    }
}
fn reject(code: StatusCode, message: &'static str) -> Response {
    (code, Json(json!({"error":message}))).into_response()
}
/// Equal secrets, compared without telling by time where they differ; different lengths are unequal.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// `%XX` and `+` as a query string carries them.
fn unescape(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(high), Some(low)) => {
                        out.push((high * 16 + low) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The first non-empty of `key`, `api_key` and `token` in the query, as the reference looks for them.
fn query_key(query: Option<&str>) -> Option<String> {
    let pairs: Vec<(String, String)> = query
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (unescape(k), unescape(v)),
            None => (unescape(p), String::new()),
        })
        .collect();
    ["key", "api_key", "token"].iter().find_map(|name| {
        let mut found = pairs.iter().filter(|(k, _)| k == name);
        let first = found.next()?;
        // A repeated parameter is a list in the reference, not a string: it is not taken.
        if found.next().is_some() || first.1.is_empty() {
            None
        } else {
            Some(first.1.clone())
        }
    })
}

/// Base64 as Node decodes it leniently: other characters are skipped, padding ends the data.
fn base64(text: &str) -> Vec<u8> {
    let mut bits = 0u32;
    let mut held = 0;
    let mut out = Vec::new();
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        bits = (bits << 6) | u32::from(v);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    out
}

/// The key in an `Authorization` header: the word `Bearer` is optional (and may be doubled), since clients put the
/// bare key there, and a header of another scheme is no key.
fn bearer_value(authorization: &str) -> &str {
    let mut rest = authorization.trim();
    while let Some((word, tail)) = rest.split_once(char::is_whitespace) {
        if !word.eq_ignore_ascii_case("bearer") {
            return "";
        }
        rest = tail.trim_start();
    }
    if rest.eq_ignore_ascii_case("bearer") {
        ""
    } else {
        rest
    }
}

impl Gate {
    /// Whether the request carries a way in that is turned on.
    fn admits(&self, h: &axum::http::HeaderMap, query: Option<&str>) -> bool {
        if self.methods.none {
            return true;
        }
        let authorization = h
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if self.methods.bearer {
            let bearer = bearer_value(authorization);
            let alt = h
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if (!bearer.is_empty() && same(self.key.as_bytes(), bearer.as_bytes()))
                || (!alt.is_empty() && same(self.key.as_bytes(), alt.as_bytes()))
            {
                return true;
            }
        }
        if self.methods.query
            && let Some(given) = query_key(query)
            && same(self.key.as_bytes(), given.as_bytes())
        {
            return true;
        }
        if self.methods.basic
            && let Some(pair) = &self.basic
            && let Some((scheme, rest)) = authorization.split_once(|c: char| text::js_space(c))
            && scheme.eq_ignore_ascii_case("basic")
        {
            let encoded = rest.trim_matches(text::js_space);
            if !encoded.is_empty()
                && encoded
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
            {
                let decoded = String::from_utf8_lossy(&base64(encoded)).into_owned();
                if let Some((user, password)) = decoded.split_once(':') {
                    let (want_user, want_password) = &**pair;
                    if same(want_user.as_bytes(), user.as_bytes())
                        & same(want_password.as_bytes(), password.as_bytes())
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// SPEC-015: the live token the request carries, by the ways in that are turned on.
    fn token(
        &self,
        h: &axum::http::HeaderMap,
        query: Option<&str>,
    ) -> Option<crate::access::Principal> {
        if !self.access.on() || self.methods.none {
            return None;
        }
        if self.methods.bearer {
            let authorization = h
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let bearer = bearer_value(authorization);
            let alt = h
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if let Some(who) = self.access.find(bearer).or_else(|| self.access.find(alt)) {
                return Some(who);
            }
        }
        if self.methods.query
            && let Some(given) = query_key(query)
        {
            // An OAuth token never rides in a URL.
            return self.access.find(&given).filter(|who| !who.oauth);
        }
        None
    }

    /// One more failure in the current minute; `Some(seconds)` once the limit is passed.
    fn failed(&self) -> Option<u64> {
        let mut f = self
            .failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = Instant::now();
        if now.duration_since(f.since) >= FAILURE_WINDOW {
            f.since = now;
            f.count = 0;
        }
        f.count += 1;
        if f.count <= MOST_FAILURES {
            return None;
        }
        let left = (f.since + FAILURE_WINDOW).saturating_duration_since(now);
        Some(left.as_millis().div_ceil(1000).max(1) as u64)
    }
}

pub async fn authorize(State(gate): State<Gate>, mut req: Request, next: Next) -> Response {
    let h = req.headers();
    // The first Host is the one judged, as Node keeps the first of several.
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !gate.hosts.allows(host) {
        return reject(
            StatusCode::MISDIRECTED_REQUEST,
            "Host header is not allowed",
        );
    }
    // Stricter than the reference by the owner's decision of 09.12.2026: a page of another site may not call in.
    if let Some(origin) = h.get(header::ORIGIN)
        && (h.get_all(header::ORIGIN).iter().count() != 1
            || origin.to_str().ok().is_none_or(|v| {
                // `https://` only for the tunnel and the names of ALLOWED_HOSTS (FR-7).
                !(v.eq_ignore_ascii_case(&format!("http://{host}"))
                    || (v.eq_ignore_ascii_case(&format!("https://{host}"))
                        && gate.hosts.listed(host)))
            }))
    {
        return reject(StatusCode::FORBIDDEN, "Origin is not allowed");
    }
    // `/` and `/health` are open to anyone the Host check lets in, as in the reference.
    let path = req.uri().path();
    // SPEC-015 FR-1: with OAuth on, its metadata and endpoints come before any token.
    if path == "/" || path == "/health" || (gate.oauth && crate::oauth::OPEN.contains(&path)) {
        return next.run(req).await;
    }
    // `authenticateMessages`: a client that put the key in the /sse URL posts to the URL it was given,
    // which carries only the session id. That id went out only over the authenticated stream.
    if gate.methods.query
        && req.method() == Method::POST
        && path == "/messages"
        && let Some(streams) = &gate.streams
        && crate::legacy::session_of(req.uri().query()).is_some_and(|id| streams.has(id))
    {
        return next.run(req).await;
    }
    if gate.admits(h, req.uri().query()) {
        // SPEC-015 FR-5: with tokens on, the old key is a way in of its own name.
        if gate.access.on() && !gate.methods.none {
            let who = crate::access::Principal {
                id: "legacy-key".to_owned(),
                name: "legacy-key".to_owned(),
                read_only: false,
                legacy: true,
                oauth: false,
            };
            let _ = gate.access.spend(&who);
            req.extensions_mut().insert(who);
        }
        return next.run(req).await;
    }
    if let Some(who) = gate.token(h, req.uri().query()) {
        if let Err(seconds) = gate.access.spend(&who) {
            let mut r = reject(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many requests for this token",
            );
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                r.headers_mut().insert(header::RETRY_AFTER, value);
            }
            return r;
        }
        req.extensions_mut().insert(who);
        return next.run(req).await;
    }
    if let Some(seconds) = gate.failed() {
        let mut r = reject(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many failed authentication attempts",
        );
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            r.headers_mut().insert(header::RETRY_AFTER, value);
        }
        return r;
    }
    let challenge = gate.oauth.then(|| crate::oauth::challenge(h));
    let mut r = reject(StatusCode::UNAUTHORIZED, "Unauthorized");
    // FR-3: the client learns where the resource metadata is.
    if let Some(value) = challenge.and_then(|c| HeaderValue::from_str(&c).ok()) {
        r.headers_mut().append(header::WWW_AUTHENTICATE, value);
    }
    if gate.methods.bearer {
        r.headers_mut().append(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"notion-terminal-mcp\""),
        );
    }
    if gate.methods.basic {
        r.headers_mut().append(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"notion-terminal-mcp\", charset=\"UTF-8\""),
        );
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_stream_limit_reads_like_the_reference_parse_int() {
        for (raw, expected) in [
            (None, 32),
            (Some(""), 32),
            (Some("0"), 32),
            (Some("-3"), 32),
            (Some("abc"), 32),
            (Some("7"), 7),
            (Some(" 12abc"), 12),
            (Some("+5"), 5),
            (Some("1e3"), 1),
            (Some("99999999999999999999999999"), usize::MAX),
        ] {
            assert_eq!(stream_limit(raw), expected, "{raw:?}");
        }
    }
    #[test]
    fn the_key_is_read_with_or_without_the_word_bearer() {
        // A live run: a client sent the bare key in `Authorization` and was refused with no word of why.
        for (header, key) in [
            ("Bearer abc", "abc"),
            ("bearer   abc", "abc"),
            ("abc", "abc"),
            ("  abc  ", "abc"),
            ("Bearer Bearer abc", "abc"),
            ("bearer BEARER abc", "abc"),
            ("Basic abc", ""),
            ("Bearer ", ""),
            ("Bearer", ""),
            ("", ""),
        ] {
            assert_eq!(super::bearer_value(header), key, "{header:?}");
        }
    }
}
