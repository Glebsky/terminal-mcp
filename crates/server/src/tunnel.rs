//! Public tunnels (SPEC-011 R4c, FR-9 to FR-11): the program of the provider, run as the TS server runs it.
//!
//! Tuna, Cloudflare and LocalTunnel get the arguments and environment of the reference, and their lines are
//! read with its patterns. ngrok is the `ngrok` program by the owner's decision of 09.12.2026, not the
//! library of the reference: its JSON log is mapped onto the states the library gives, with the same
//! pauses between attempts. Each program runs in a job that ends when the server ends.
use crate::{control, gate::Hosts, settings};
use mcp_terminal_core::{paths, text};
use mcp_terminal_handles::job::{self, Job};
use serde_json::{Map, Value, json};
use std::{path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_SUSPENDED: u32 = 0x0000_0004;
const NO_ADDRESS: Duration = Duration::from_secs(40);
const LONGEST_LINE: usize = 8192;
const QUICK_NOTICE: &str = "Quick Tunnel is for testing only: its address changes on restart. Use /mcp for non-streaming requests; /sse and SSE streaming are not supported. Use a named tunnel for a stable address.";
const LT_NOTICE: &str = "Unverified endpoint: LocalTunnel may require a password/interstitial page that blocks MCP clients. Not recommended for permanent MCP use.";
const NO_ADDRESS_MESSAGE: &str = "No public tunnel after 40 seconds. Check CLI installation, provider login, quota and network; then restart the server.";
const AUTH_MESSAGE: &str = "Provider authentication failed. Check the provider credentials in Settings (MCP Bearer authentication is separate).";
const NGROK_START: &str = "Unable to connect to ngrok; check token and network. Retrying.";
const NGROK_AGAIN: &str = "Unable to connect to ngrok; check provider token and network. Retrying.";
const BAD_NAMED_URL: &str = "Set the HTTPS origin routed to this server in the Cloudflare dashboard (no path, credentials or port).";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    None,
    Ngrok,
    Tuna,
    Cloudflare,
    LocalTunnel,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Provider::None => "none",
            Provider::Ngrok => "ngrok",
            Provider::Tuna => "tuna",
            Provider::Cloudflare => "cloudflare",
            Provider::LocalTunnel => "localtunnel",
        }
    }

    /// `TUNNEL_PROVIDER`, or ngrok by the older `NGROK_ENABLED=true` when it is not named.
    pub fn read(named: &str, ngrok_enabled: Option<&str>) -> Result<Provider, &'static str> {
        match named.trim_matches(text::js_space).to_lowercase().as_str() {
            "none" => Ok(Provider::None),
            "ngrok" => Ok(Provider::Ngrok),
            "tuna" => Ok(Provider::Tuna),
            "cloudflare" => Ok(Provider::Cloudflare),
            "localtunnel" => Ok(Provider::LocalTunnel),
            "" if ngrok_enabled
                .is_some_and(|v| v.trim_matches(text::js_space).eq_ignore_ascii_case("true")) =>
            {
                Ok(Provider::Ngrok)
            }
            "" => Ok(Provider::None),
            _ => Err(
                "Unsupported TUNNEL_PROVIDER. Choose none, ngrok, tuna, cloudflare or localtunnel.",
            ),
        }
    }
}

/// What the tunnel of this run needs, read as the reference reads it.
#[derive(Clone, Debug)]
pub struct Config {
    pub provider: Provider,
    host: String,
    port: u16,
    executable: String,
    ngrok_token: String,
    ngrok_domain: String,
    tuna_key: String,
    tuna_subdomain: String,
    named: bool,
    cloudflare_token: String,
    cloudflare_url: String,
    lt_subdomain: String,
    secrets: Vec<String>,
}

/// `(process.env.KEY || default).trim()`.
fn setting(key: &str, default: &str) -> String {
    settings::var(key)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_owned())
        .trim_matches(text::js_space)
        .to_owned()
}

impl Config {
    pub fn read(provider: Provider, host: &str, port: u16, api_key: &str) -> Config {
        let ngrok_token = settings::var("NGROK_AUTHTOKEN")
            .filter(|v| !v.is_empty())
            .or_else(|| settings::var("NGROK_TOKEN").filter(|v| !v.is_empty()))
            .unwrap_or_default()
            .trim_matches(text::js_space)
            .to_owned();
        let executable = match provider {
            Provider::Ngrok => setting("NGROK_EXECUTABLE", "ngrok"),
            Provider::Tuna => setting("TUNA_EXECUTABLE", "tuna"),
            Provider::Cloudflare => setting("CLOUDFLARED_EXECUTABLE", "cloudflared"),
            Provider::LocalTunnel => setting("LOCALTUNNEL_EXECUTABLE", "lt"),
            Provider::None => String::new(),
        };
        let tuna_key = setting("TUNA_API_KEY", "");
        let cloudflare_token = setting("CLOUDFLARE_TUNNEL_TOKEN", "");
        let secrets = [api_key, &ngrok_token, &tuna_key, &cloudflare_token]
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| (*s).to_owned())
            .collect();
        Config {
            provider,
            host: host.to_owned(),
            port,
            executable,
            ngrok_domain: setting("NGROK_DOMAIN", ""),
            ngrok_token,
            tuna_key,
            tuna_subdomain: setting("TUNA_SUBDOMAIN", ""),
            named: settings::var("CLOUDFLARE_MODE").as_deref() == Some("named"),
            cloudflare_token,
            cloudflare_url: setting("CLOUDFLARE_PUBLIC_URL", ""),
            lt_subdomain: setting("LOCALTUNNEL_SUBDOMAIN", ""),
            secrets,
        }
    }

    /// `NGROK_DOMAIN`, which the reference lets in as a Host whatever the provider.
    pub fn ngrok_domain(&self) -> &str {
        &self.ngrok_domain
    }
}

/// Where the state goes: the desktop, and the Host check for the address of the tunnel.
struct Board {
    hosts: Hosts,
    secrets: Vec<String>,
}

impl Board {
    fn set(&self, provider: &str, state: &str, url: Option<&str>, error: Option<&str>) {
        let mut status = Map::new();
        status.insert("type".into(), json!("tunnel:status"));
        status.insert("provider".into(), json!(provider));
        status.insert("state".into(), json!(state));
        let mut temporary = None;
        if let Some(url) = url
            && matches!(state, "connected" | "unverified")
        {
            let host = url.trim_start_matches("https://").to_lowercase();
            if !self.hosts.listed_exactly(&host) {
                temporary = Some(host);
            }
            status.insert("url".into(), json!(url));
        }
        self.hosts.set_temporary(temporary);
        if let Some(error) = error {
            status.insert("error".into(), json!(redact(error, &self.secrets)));
        }
        let _ = control::emit(Value::Object(status));
    }

    /// A failure the reference words itself: its journal line is the text as it is.
    fn fail(&self, provider: &str, message: &str) {
        self.set(provider, "error", None, Some(message));
        eprintln!("[Tunnel] {message}");
    }

    /// A failure caught from preparing the program: hidden in the journal as well, as in the reference.
    fn fail_caught(&self, provider: &str, message: &str) {
        let message = redact(message, &self.secrets);
        self.set(provider, "error", None, Some(&message));
        eprintln!("[Tunnel] {message}");
    }
}

/// `redactTunnelError`: the secrets themselves, then anything that looks like a credential, at most 500 units.
pub fn redact(message: &str, secrets: &[String]) -> String {
    let mut text = message.to_owned();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        text = text.replace(secret.as_str(), "[redacted]");
    }
    cut_utf16(&mask(&text), 500)
}

/// The length of `Bearer`, `authtoken`, `api[_-]?key` or `token` at `i`, in any case.
fn credential_word(lower: &[u8], i: usize) -> Option<usize> {
    let rest = &lower[i..];
    for word in [&b"bearer"[..], b"authtoken"] {
        if rest.starts_with(word) {
            return Some(word.len());
        }
    }
    if let Some(after) = rest.strip_prefix(b"api") {
        if after.starts_with(b"key") {
            return Some(6);
        }
        if matches!(after.first(), Some(b'_' | b'-')) && after[1..].starts_with(b"key") {
            return Some(7);
        }
    }
    rest.starts_with(b"token").then_some(5)
}

/// `/(Bearer|authtoken|api[_-]?key|token)([=:\s]+)[^\s,;]+/gi` replaced by `$1$2[redacted]`.
fn mask(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let separator = |c: char| c == '=' || c == ':' || text::js_space(c);
    let mut out = String::new();
    let (mut i, mut copied) = (0, 0);
    while i < bytes.len() {
        if let Some(len) = credential_word(bytes, i) {
            let mut j = i + len;
            let start = j;
            while let Some(c) = s[j..].chars().next().filter(|c| separator(*c)) {
                j += c.len_utf8();
            }
            if j > start {
                let mut value = j;
                while let Some(c) = s[value..]
                    .chars()
                    .next()
                    .filter(|c| !(*c == ',' || *c == ';' || text::js_space(*c)))
                {
                    value += c.len_utf8();
                }
                // The separators give back their last `=` or `:` when nothing else is left for the value.
                let mut from = j;
                if value == j && j - start > 1 && matches!(bytes[j - 1], b'=' | b':') {
                    from = j - 1;
                }
                if value > from {
                    out.push_str(&s[copied..from]);
                    out.push_str("[redacted]");
                    copied = value;
                    i = value;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.push_str(&s[copied..]);
    out
}

fn cut_utf16(s: &str, most: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in s.chars() {
        units += c.len_utf16();
        if units > most {
            break;
        }
        out.push(c);
    }
    out
}

/// The line without terminal colours: `/\x1b\[[0-9;]*[A-Za-z]/g`.
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find("\x1b[") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 2..];
        let end = tail
            .find(|c: char| !(c.is_ascii_digit() || c == ';'))
            .unwrap_or(tail.len());
        match tail[end..].chars().next() {
            Some(c) if c.is_ascii_alphabetic() => rest = &tail[end + 1..],
            _ => {
                out.push('\x1b');
                rest = &rest[i + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The public address in a line of the program, as `extractPublicTunnelUrl` finds it.
pub fn address(provider: Provider, line: &str) -> Option<String> {
    let clean = plain(line);
    let lower = clean.to_ascii_lowercase();
    let gate: &[&str] = match provider {
        Provider::Tuna => &["forwarding", "public url", "tunnel url", "https endpoint"],
        Provider::LocalTunnel => &["your url is:"],
        _ => &[],
    };
    if !gate.is_empty() && !gate.iter().any(|g| lower.contains(g)) {
        return None;
    }
    let suffixes: &[&str] = match provider {
        Provider::Tuna => &[".tuna.am"],
        Provider::Cloudflare => &[".trycloudflare.com"],
        _ => &[".loca.lt", ".localtunnel.me"],
    };
    let b = lower.as_bytes();
    let mut i = 0;
    while i + 8 <= b.len() {
        if &b[i..i + 8] == b"https://" {
            let mut j = i + 8;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'-') {
                j += 1;
            }
            if j > i + 8 {
                let host = &lower[i + 8..j];
                let mut port = None;
                if j < b.len() && b[j] == b':' {
                    let mut k = j + 1;
                    while k < b.len() && b[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > j + 1 {
                        port = Some(lower[j + 1..k].parse::<u64>().unwrap_or(u64::MAX));
                        j = k;
                    }
                }
                // `new URL` drops the default port 443; any other port is refused.
                if port.is_none_or(|p| p == 443) && suffixes.iter().any(|s| host.ends_with(s)) {
                    return Some(format!("https://{host}"));
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    None
}

/// `CLOUDFLARE_PUBLIC_URL` as `namedCloudflareUrl` admits it.
pub fn named_address(raw: &str) -> Result<String, &'static str> {
    let Some((scheme, rest)) = raw.split_once("://") else {
        return Err("Invalid URL");
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(BAD_NAMED_URL);
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if !(tail.is_empty() || tail == "/") || authority.contains('@') {
        return Err(BAD_NAMED_URL);
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if port.is_some_and(|p| !(p.is_empty() || p.parse::<u32>() == Ok(443))) {
        return Err(BAD_NAMED_URL);
    }
    let host = host.to_ascii_lowercase();
    if host.is_empty() {
        return Err("Invalid URL");
    }
    let labels: Vec<&str> = host.split('.').collect();
    let shaped = labels.len() > 1
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let local = matches!(labels.last(), Some(&("localhost" | "local" | "internal")));
    let numeric = labels.len() == 4 && labels.iter().all(|l| l.bytes().all(|b| b.is_ascii_digit()));
    if !shaped || local || numeric {
        return Err(BAD_NAMED_URL);
    }
    Ok(format!("https://{host}"))
}

/// `^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$`.
fn subdomain_fits(s: &str) -> bool {
    let b = s.as_bytes();
    let edge = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (3..=63).contains(&b.len())
        && edge(b[0])
        && edge(b[b.len() - 1])
        && b.iter().all(|c| edge(*c) || *c == b'-')
}

/// The pause before the next ngrok attempt: `min(2000 * 2^attempt, 60000)` ms.
pub fn pause(attempt: u32) -> Duration {
    let factor = 1u64.checked_shl(attempt).unwrap_or(u64::MAX);
    Duration::from_millis(2000u64.saturating_mul(factor).min(60_000))
}

/// The local address the tunnel forwards to: all interfaces become 127.0.0.1, IPv6 is bracketed.
fn target(host: &str, port: u16, bracketed_any: bool) -> (String, String) {
    let any = host == "0.0.0.0" || host == "::" || (bracketed_any && host == "[::]");
    let name = if any { "127.0.0.1" } else { host }.to_owned();
    let shown = if name.contains(':') && !name.starts_with('[') {
        format!("[{name}]")
    } else {
        name.clone()
    };
    (name.clone(), format!("{shown}:{port}"))
}

/// A program and the fixed arguments before those of the tunnel.
struct Program {
    command: String,
    prefix: Vec<String>,
}

fn is_file(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

fn ends_with_any(path: &str, endings: &[&str]) -> bool {
    let lower = path.to_ascii_lowercase();
    endings.iter().any(|e| lower.ends_with(e))
}

fn search_path(name: &str) -> impl Iterator<Item = String> {
    let path = std::env::var("PATH").unwrap_or_default();
    let name = name.to_owned();
    path.split(';')
        .filter(|d| !d.is_empty())
        .map(|d| {
            let d = d.strip_prefix('"').unwrap_or(d);
            let d = d.strip_suffix('"').unwrap_or(d);
            Path::new(d).join(&name).to_string_lossy().into_owned()
        })
        .collect::<Vec<_>>()
        .into_iter()
}

/// Node for the npm launcher of LocalTunnel; the reference runs it with its own Node.
fn node(script: String) -> Result<Program, String> {
    search_path("node.exe")
        .find(|c| is_file(c))
        .map(|command| Program {
            command,
            prefix: vec![script],
        })
        .ok_or_else(|| {
            "LocalTunnel needs Node.js (node.exe) in PATH to run its npm launcher.".to_owned()
        })
}

/// `resolveTunnelCommand`: a program by path or from PATH, never a shell line.
fn resolve(provider: Provider, executable: &str) -> Result<Program, String> {
    if executable.is_empty() || executable.contains(['\r', '\n', '\0']) {
        return Err("Choose a CLI executable, not a shell command.".to_owned());
    }
    let by_path = Path::new(executable).is_absolute()
        || executable.contains('/')
        || executable.contains('\\');
    let has_extension = Path::new(executable).extension().is_some();
    let extensions: &[&str] = if has_extension {
        &[""]
    } else {
        &[".exe", ".cmd"]
    };
    let candidates: Vec<String> = if by_path {
        let cwd = std::env::current_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        extensions
            .iter()
            .map(|e| paths::resolve(&[&format!("{executable}{e}")], &cwd))
            .collect()
    } else {
        let mut all = Vec::new();
        let path = std::env::var("PATH").unwrap_or_default();
        for dir in path.split(';').filter(|d| !d.is_empty()) {
            let dir = dir.strip_prefix('"').unwrap_or(dir);
            let dir = dir.strip_suffix('"').unwrap_or(dir);
            for e in extensions {
                all.push(
                    Path::new(dir)
                        .join(format!("{executable}{e}"))
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        all
    };
    for candidate in candidates {
        if !is_file(&candidate) {
            continue;
        }
        if provider == Provider::LocalTunnel && ends_with_any(&candidate, &[".cmd"]) {
            let dir = Path::new(&candidate).parent().unwrap_or(Path::new(""));
            let script = dir
                .join("node_modules")
                .join("localtunnel")
                .join("bin")
                .join("lt.js");
            let script = script.to_string_lossy().into_owned();
            if !Path::new(&script).exists() {
                return Err(format!(
                    "ENOENT: no such file or directory, access '{script}'"
                ));
            }
            return node(script);
        }
        if ends_with_any(&candidate, &[".cmd", ".bat", ".ps1"]) {
            continue;
        }
        let base = Path::new(&candidate)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        if provider == Provider::LocalTunnel && base.as_deref() == Some("lt.js") {
            return node(candidate);
        }
        return Ok(Program {
            command: candidate,
            prefix: Vec::new(),
        });
    }
    let instructions = match provider {
        Provider::Tuna => "Install Tuna CLI: https://tuna.am/docs/ (then tuna login).",
        Provider::Cloudflare => {
            "Install cloudflared: https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/"
        }
        Provider::LocalTunnel => {
            "Install LocalTunnel explicitly: npm install -g localtunnel (https://github.com/localtunnel/localtunnel)."
        }
        Provider::Ngrok => {
            "Install ngrok: https://ngrok.com/download (then ngrok config add-authtoken)."
        }
        Provider::None => "Install the provider CLI.",
    };
    Err(format!(
        "CLI not found. {instructions} Restart the desktop app after changing PATH, or choose its executable path in Settings."
    ))
}

/// Names a tunnel program does not get: the server's key and every provider's credentials.
fn hidden(name: &str) -> bool {
    matches!(name, "MCP_API_KEY" | "TUNNEL_TOKEN" | "DOTENV_PATH")
        || ["NGROK_", "TUNA_", "CLOUDFLARE_", "CLOUDFLARED_"]
            .iter()
            .any(|p| name.starts_with(p))
}

/// A started program: its job, and its lines from both outputs.
struct Running {
    child: Child,
    tree: Job,
    lines: mpsc::UnboundedReceiver<String>,
    open: bool,
}

impl Running {
    async fn end(&mut self) {
        let _ = self.tree.terminate(1);
        let _ = timeout(Duration::from_secs(2), self.child.wait()).await;
    }
}

/// Lines split as the reference splits them, `\r\n`, `\n` or `\r`, each cut at 8192 characters.
fn read_lines<R: AsyncRead + Unpin + Send + 'static>(
    mut from: R,
    to: mpsc::UnboundedSender<String>,
) {
    tokio::spawn(async move {
        let send = |bytes: &[u8]| {
            let line: String = String::from_utf8_lossy(bytes)
                .chars()
                .take(LONGEST_LINE)
                .collect();
            let _ = to.send(line);
        };
        let mut held: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = match from.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            held.extend_from_slice(&chunk[..n]);
            let (mut start, mut i) = (0, 0);
            while i < held.len() {
                if held[i] == b'\n' || held[i] == b'\r' {
                    send(&held[start..i]);
                    if held[i] == b'\r' && held.get(i + 1) == Some(&b'\n') {
                        i += 1;
                    }
                    start = i + 1;
                }
                i += 1;
            }
            held.drain(..start);
            let most = LONGEST_LINE * 4;
            if held.len() > most {
                held.drain(..held.len() - most);
            }
        }
        if !held.is_empty() {
            send(&held);
        }
    });
}

fn launch(
    program: &Program,
    args: &[String],
    extra: &[(&str, String)],
) -> std::io::Result<Running> {
    // The server's own pipes to its parent stay out of the tunnel program.
    job::private_std_handles();
    let mut command = Command::new(&program.command);
    command.args(&program.prefix).args(args).env_clear();
    for (name, value) in std::env::vars_os() {
        if !hidden(&name.to_string_lossy()) {
            command.env(name, value);
        }
    }
    for (name, value) in settings::file_only() {
        if !hidden(&name) {
            command.env(name, value);
        }
    }
    for (name, value) in extra {
        command.env(name, value);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let tree = Job::ending_with_owner()?;
    let mut child = command.spawn()?;
    // Suspended until it is in the job, so nothing it starts can be outside it.
    let placed = match child.raw_handle() {
        Some(handle) => tree.assign(handle),
        None => Err(std::io::Error::other(
            "the tunnel program has no process handle",
        )),
    };
    let resumed = placed.and_then(|()| match child.id() {
        Some(pid) => job::resume(pid),
        None => Err(std::io::Error::other(
            "the tunnel program has no process number",
        )),
    });
    if let Err(error) = resumed {
        let _ = child.start_kill();
        return Err(error);
    }
    let (to, lines) = mpsc::unbounded_channel();
    if let Some(out) = child.stdout.take() {
        read_lines(out, to.clone());
    }
    if let Some(err) = child.stderr.take() {
        read_lines(err, to);
    }
    Ok(Running {
        child,
        tree,
        lines,
        open: true,
    })
}

fn exit_code(status: std::io::Result<std::process::ExitStatus>) -> String {
    status
        .ok()
        .and_then(|s| s.code())
        .map(|c| (c as u32).to_string())
        .unwrap_or_else(|| "null".to_owned())
}

/// The lines of one Tuna, Cloudflare or LocalTunnel program, judged as the reference judges them.
struct Watch<'a> {
    board: &'a Board,
    provider: Provider,
    named: bool,
    address: String,
    connected: bool,
    deadline: Option<Instant>,
}

fn registered(lower: &str) -> bool {
    const PHRASE: &str = "registered tunnel connection";
    let word = |b: Option<&u8>| b.is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
    let b = lower.as_bytes();
    lower.match_indices(PHRASE).any(|(i, _)| {
        !word(i.checked_sub(1).and_then(|k| b.get(k))) && !word(b.get(i + PHRASE.len()))
    })
}

fn invalid_api_key(lower: &str) -> bool {
    lower.match_indices("invalid api").any(|(i, _)| {
        let after = &lower[i + 11..];
        let mut chars = after.chars();
        after.starts_with("key")
            || chars
                .next()
                .is_some_and(|c| c != '\n' && c != '\r' && chars.as_str().starts_with("key"))
    })
}

impl Watch<'_> {
    /// A failure to report, when the line is one.
    fn line(&mut self, line: &str) -> Option<&'static str> {
        let name = self.provider.name();
        let lower = line.to_ascii_lowercase();
        let url = if self.named {
            registered(&lower).then(|| self.address.clone())
        } else {
            address(self.provider, line)
        };
        if let Some(url) = url {
            self.connected = true;
            self.deadline = None;
            let quick = self.provider == Provider::Cloudflare && !self.named;
            let limited = self.provider == Provider::LocalTunnel || quick;
            let warning = if self.provider == Provider::LocalTunnel {
                Some(LT_NOTICE)
            } else if quick {
                Some(QUICK_NOTICE)
            } else {
                None
            };
            let state = if limited { "unverified" } else { "connected" };
            self.board.set(name, state, Some(&url), warning);
            let mark = if limited { " (unverified)" } else { "" };
            println!("[Tunnel] {name} public address assigned: {url}/mcp{mark}");
        } else if invalid_api_key(&lower)
            || [
                "invalid token",
                "authentication failed",
                "unauthorized",
                "err_tunnel",
                "failed to authenticate",
            ]
            .iter()
            .any(|w| lower.contains(w))
        {
            return Some(AUTH_MESSAGE);
        } else if self.connected
            && [
                "disconnect",
                "reconnecting",
                "connection lost",
                "unregistered tunnel connection",
            ]
            .iter()
            .any(|w| lower.contains(w))
        {
            self.connected = false;
            self.board.set(name, "starting", None, None);
            self.deadline = Some(Instant::now() + NO_ADDRESS);
        }
        None
    }
}

type Prepared = (Program, Vec<String>, Vec<(&'static str, String)>, String);

fn prepare(cfg: &Config, named: bool) -> Result<Prepared, String> {
    let provider = cfg.provider;
    if provider == Provider::Cloudflare && !named {
        eprintln!("[Tunnel] {QUICK_NOTICE}");
    }
    if named && cfg.cloudflare_token.is_empty() {
        return Err(
            "Cloudflare named tunnel requires a connector token from the Cloudflare dashboard."
                .to_owned(),
        );
    }
    let address = if named {
        named_address(&cfg.cloudflare_url)?
    } else {
        String::new()
    };
    let (local, target) = target(&cfg.host, cfg.port, true);
    let program = resolve(provider, &cfg.executable)?;
    let local_url = format!("http://{target}");
    let mut args: Vec<String> = match provider {
        Provider::Tuna => vec!["http".into(), local_url],
        Provider::Cloudflare if named => {
            vec!["tunnel".into(), "--no-autoupdate".into(), "run".into()]
        }
        Provider::Cloudflare => vec![
            "tunnel".into(),
            "--no-autoupdate".into(),
            "--url".into(),
            local_url,
        ],
        _ => vec![
            "--port".into(),
            cfg.port.to_string(),
            "--local-host".into(),
            local,
        ],
    };
    if provider == Provider::LocalTunnel && !cfg.lt_subdomain.is_empty() {
        if !subdomain_fits(&cfg.lt_subdomain) {
            return Err("LocalTunnel subdomain must contain 3\u{2013}63 lowercase letters, numbers or hyphens.".to_owned());
        }
        args.push("--subdomain".into());
        args.push(cfg.lt_subdomain.clone());
    }
    let mut extra: Vec<(&'static str, String)> = Vec::new();
    if provider == Provider::Tuna {
        extra.push(("TUNA_TUI", "0".into()));
        extra.push(("TUNA_INSPECT", "false".into()));
        extra.push(("NONINTERACTIVE", "1".into()));
        if !cfg.tuna_key.is_empty() {
            extra.push(("TUNA_API_KEY", cfg.tuna_key.clone()));
        }
        if !cfg.tuna_subdomain.is_empty() {
            extra.push(("TUNA_SUBDOMAIN", cfg.tuna_subdomain.clone()));
        }
    }
    if named {
        extra.push(("TUNNEL_TOKEN", cfg.cloudflare_token.clone()));
    }
    Ok((program, args, extra, address))
}

/// `startCliTunnel`: one program, until it fails, ends or the server stops.
async fn cli(board: &Board, cfg: &Config, stop: &CancellationToken) {
    let name = cfg.provider.name();
    board.set(name, "starting", None, None);
    let named = cfg.provider == Provider::Cloudflare && cfg.named;
    let (program, args, extra, address) = match prepare(cfg, named) {
        Ok(prepared) => prepared,
        Err(message) => return board.fail_caught(name, &message),
    };
    println!("[Tunnel] Starting {name}...");
    let Ok(mut run) = launch(&program, &args, &extra) else {
        return board.fail(
            name,
            &format!("Unable to launch {name}. Check the CLI executable path and installation instructions in Settings."),
        );
    };
    let mut watch = Watch {
        board,
        provider: cfg.provider,
        named,
        address,
        connected: false,
        deadline: Some(Instant::now() + NO_ADDRESS),
    };
    let status = loop {
        let deadline = watch.deadline;
        tokio::select! {
            () = stop.cancelled() => return run.end().await,
            () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                board.fail(name, NO_ADDRESS_MESSAGE);
                return run.end().await;
            }
            line = run.lines.recv(), if run.open => match line {
                Some(line) => if let Some(message) = watch.line(&line) {
                    board.fail(name, message);
                    return run.end().await;
                },
                None => run.open = false,
            },
            status = run.child.wait() => break status,
        }
    };
    // The reference hears the end only after both outputs closed: what is left is still read.
    let drained = Instant::now() + Duration::from_secs(2);
    while run.open {
        tokio::select! {
            () = stop.cancelled() => return run.end().await,
            () = sleep_until(drained) => break,
            line = run.lines.recv() => match line {
                Some(line) => if let Some(message) = watch.line(&line) {
                    board.fail(name, message);
                    return run.end().await;
                },
                None => run.open = false,
            },
        }
    }
    let code = exit_code(status);
    board.fail(
        name,
        &format!(
            "{name} exited (code {code}). Check login, quota and network, then restart the server."
        ),
    );
    run.end().await;
}

enum NgrokLine {
    Ready(String),
    Closed,
    Problem(String),
    Other,
}

/// `https://host` with nothing after the host, lower-cased.
fn public_origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    (!rest.is_empty()
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
    .then(|| format!("https://{}", rest.to_ascii_lowercase()))
}

/// A line of `ngrok --log stdout --log-format json`.
fn ngrok_line(line: &str) -> NgrokLine {
    let line = line.trim();
    if line.is_empty() {
        return NgrokLine::Other;
    }
    let Ok(Value::Object(record)) = serde_json::from_str::<Value>(line) else {
        return NgrokLine::Problem(line.to_owned());
    };
    let field = |k: &str| record.get(k).and_then(Value::as_str).unwrap_or("");
    let msg = field("msg").to_ascii_lowercase();
    if msg == "started tunnel"
        && let Some(url) = public_origin(field("url"))
    {
        return NgrokLine::Ready(url);
    }
    if [
        "session closed",
        "terminating session",
        "heartbeat timeout",
        "failed to reconnect",
        "reconnecting",
    ]
    .iter()
    .any(|w| msg.contains(w))
    {
        return NgrokLine::Closed;
    }
    let err = field("err");
    if !err.is_empty() && err != "<nil>" {
        return NgrokLine::Problem(err.to_owned());
    }
    if matches!(field("lvl"), "eror" | "crit") {
        return NgrokLine::Problem(msg);
    }
    NgrokLine::Other
}

enum Once {
    Stopped,
    Closed,
    Failed(String),
}

/// One ngrok program: what the library's `forward` and its status changes give in the reference.
async fn ngrok_once(
    board: &Board,
    cfg: &Config,
    stop: &CancellationToken,
    attempt: &mut u32,
) -> Once {
    let program = match resolve(Provider::Ngrok, &cfg.executable) {
        Ok(program) => program,
        Err(message) => return Once::Failed(message),
    };
    let (_, target) = target(&cfg.host, cfg.port, false);
    let args = ngrok_args(&target, &cfg.ngrok_domain, &cfg.ngrok_token);
    let extra: Vec<(&str, String)> = Vec::new();
    let mut run = match launch(&program, &args, &extra) {
        Ok(run) => run,
        Err(error) => return Once::Failed(format!("Unable to launch ngrok: {error}")),
    };
    let mut connected = false;
    let mut last = String::new();
    let status = loop {
        tokio::select! {
            () = stop.cancelled() => {
                run.end().await;
                return Once::Stopped;
            }
            line = run.lines.recv(), if run.open => match line.as_deref().map(ngrok_line) {
                None => run.open = false,
                Some(NgrokLine::Ready(url)) => {
                    connected = true;
                    *attempt = 0;
                    board.set("ngrok", "connected", Some(&url), None);
                    println!("[Tunnel] ngrok ready: {url}/mcp");
                }
                Some(NgrokLine::Closed) if connected => {
                    run.end().await;
                    return Once::Closed;
                }
                Some(NgrokLine::Problem(text)) => last = text,
                Some(_) => {}
            },
            status = run.child.wait() => break status,
        }
    };
    let drained = Instant::now() + Duration::from_secs(1);
    while run.open {
        tokio::select! {
            () = sleep_until(drained) => break,
            line = run.lines.recv() => match line.as_deref().map(ngrok_line) {
                None => run.open = false,
                Some(NgrokLine::Problem(text)) => last = text,
                Some(_) => {}
            },
        }
    }
    run.end().await;
    if connected {
        return Once::Closed;
    }
    if last.is_empty() {
        last = format!("ngrok exited (code {})", exit_code(status));
    }
    Once::Failed(last)
}

/// The arguments of the `ngrok` program for one tunnel to `target`.
fn ngrok_args(target: &str, domain: &str, token: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        "http",
        &format!("http://{target}"),
        "--log",
        "stdout",
        "--log-format",
        "json",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    if !domain.is_empty() {
        args.push("--domain".into());
        args.push(domain.to_owned());
    }
    // The program does not read `NGROK_AUTHTOKEN` from its environment (the library does): without the argument it
    // used its own saved token, which may belong to another account than the domain (ERR_NGROK_320).
    if !token.is_empty() {
        args.push("--authtoken".into());
        args.push(token.to_owned());
    }
    args
}

/// `startNgrokTunnel` with its reconnects, until the server stops.
async fn ngrok(board: &Board, cfg: &Config, stop: &CancellationToken) {
    board.set("ngrok", "starting", None, None);
    println!("Starting ngrok tunnel...");
    let mut attempt: u32 = 0;
    let mut first = true;
    loop {
        match ngrok_once(board, cfg, stop, &mut attempt).await {
            Once::Stopped => return,
            Once::Closed => {
                board.set("ngrok", "starting", None, None);
                eprintln!("[Ngrok] Tunnel status: closed. Reconnecting...");
            }
            Once::Failed(message) => {
                let message = redact(&message, &board.secrets);
                if first {
                    eprintln!("[Ngrok] Failed to start tunnel: {message}");
                    board.set("ngrok", "error", None, Some(NGROK_START));
                } else {
                    eprintln!("[Ngrok] Reconnect failed: {message}");
                    board.set("ngrok", "error", None, Some(NGROK_AGAIN));
                }
            }
        }
        first = false;
        let wait = pause(attempt);
        attempt = attempt.saturating_add(1);
        println!(
            "[Ngrok] Reconnect attempt #{attempt} in {}s...",
            wait.as_secs()
        );
        tokio::select! {
            () = stop.cancelled() => return,
            () = sleep(wait) => {}
        }
    }
}

async fn keep(board: Arc<Board>, cfg: Config, stop: CancellationToken) {
    let name = cfg.provider.name();
    match cfg.provider {
        Provider::None => board.set(name, "disabled", None, None),
        Provider::Ngrok => ngrok(&board, &cfg, &stop).await,
        _ => cli(&board, &cfg, &stop).await,
    }
    stop.cancelled().await;
    board.set(name, "disabled", None, None);
}

/// The tunnel of this run, kept until the server stops.
pub struct Tunnel {
    task: JoinHandle<()>,
}

pub fn start(cfg: Config, hosts: Hosts, stop: CancellationToken) -> Tunnel {
    let board = Arc::new(Board {
        hosts,
        secrets: cfg.secrets.clone(),
    });
    Tunnel {
        task: tokio::spawn(keep(board, cfg, stop)),
    }
}

impl Tunnel {
    /// Waits a moment for the program to be ended and `disabled` to be told, as `stopTunnel` does.
    pub async fn finish(self) {
        let _ = timeout(Duration::from_secs(2), self.task).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_found_as_the_reference_finds_them() {
        let tuna = "Forwarding \x1b[32mhttps://Unit.ru.tuna.am\x1b[0m -> localhost:1234";
        assert_eq!(
            address(Provider::Tuna, tuna).as_deref(),
            Some("https://unit.ru.tuna.am")
        );
        assert_eq!(address(Provider::Tuna, "https://unit.ru.tuna.am"), None);
        assert_eq!(
            address(Provider::Cloudflare, "|  https://a-b.trycloudflare.com  |").as_deref(),
            Some("https://a-b.trycloudflare.com")
        );
        assert_eq!(
            address(Provider::Cloudflare, "https://a.trycloudflare.com:8443"),
            None
        );
        assert_eq!(
            address(Provider::Cloudflare, "https://a.trycloudflare.com:443").as_deref(),
            Some("https://a.trycloudflare.com")
        );
        assert_eq!(
            address(Provider::LocalTunnel, "your url is: https://x.loca.lt").as_deref(),
            Some("https://x.loca.lt")
        );
        assert_eq!(address(Provider::LocalTunnel, "https://x.loca.lt"), None);
    }

    #[test]
    fn the_named_address_is_judged_as_the_reference_judges_it() {
        assert_eq!(
            named_address("https://MCP.Example.com/").as_deref(),
            Ok("https://mcp.example.com")
        );
        assert_eq!(named_address(""), Err("Invalid URL"));
        for bad in [
            "http://a.com",
            "https://a.com/x",
            "https://u@a.com",
            "https://a.com:8443",
            "https://a.local",
            "https://1.2.3.4",
            "https://host",
        ] {
            assert_eq!(named_address(bad), Err(BAD_NAMED_URL), "{bad}");
        }
    }

    #[test]
    fn secrets_and_credentials_are_hidden() {
        let secrets = vec!["s3cr3t-value".to_owned()];
        assert_eq!(
            redact("key s3cr3t-value here", &secrets),
            "key [redacted] here"
        );
        assert_eq!(
            redact("authtoken=abc,next", &[]),
            "authtoken=[redacted],next"
        );
        assert_eq!(redact("Bearer xyz", &[]), "Bearer [redacted]");
        assert_eq!(redact("api-key: 123", &[]), "api-key: [redacted]");
        assert_eq!(redact("tokens only", &[]), "tokens only");
        assert_eq!(redact(&"a".repeat(600), &[]).len(), 500);
    }

    #[test]
    fn pauses_grow_to_a_minute() {
        let secs: Vec<u64> = (0..8).map(|a| pause(a).as_secs()).collect();
        assert_eq!(secs, [2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(pause(200).as_secs(), 60);
    }

    #[test]
    fn settings_name_the_provider_as_the_reference_does() {
        assert_eq!(Provider::read(" Tuna ", None), Ok(Provider::Tuna));
        assert_eq!(Provider::read("", Some(" TRUE ")), Ok(Provider::Ngrok));
        assert_eq!(Provider::read("", Some("1")), Ok(Provider::None));
        assert_eq!(Provider::read("none", Some("true")), Ok(Provider::None));
        assert!(Provider::read("frp", None).is_err());
        assert!(
            subdomain_fits("my-app")
                && !subdomain_fits("ab")
                && !subdomain_fits("-ab")
                && !subdomain_fits("Abc")
        );
    }

    #[test]
    fn ngrok_lines_map_onto_library_states() {
        let ready = r#"{"lvl":"info","msg":"started tunnel","url":"https://Abc.ngrok-free.app"}"#;
        assert!(
            matches!(ngrok_line(ready), NgrokLine::Ready(u) if u == "https://abc.ngrok-free.app")
        );
        let closed = r#"{"lvl":"eror","msg":"session closed, starting reconnect loop"}"#;
        assert!(matches!(ngrok_line(closed), NgrokLine::Closed));
        assert!(matches!(
            ngrok_line("ERROR: authentication failed"),
            NgrokLine::Problem(_)
        ));
        assert!(registered(
            "2026 inf registered tunnel connection connindex=0"
        ));
        assert!(!registered("unregistered tunnel connection"));
        assert!(invalid_api_key("invalid api_key") && invalid_api_key("invalid apikey"));
    }
    /// A live run: the token of the settings went to the program as an environment variable, which the program
    /// does not read, so it used its own saved token of another account and the domain was refused (ERR_NGROK_320).
    #[test]
    fn the_token_of_the_settings_goes_to_the_program_as_its_argument() {
        let with = ngrok_args("127.0.0.1:3199", "my.ngrok-free.dev", "tok-123");
        let at = with
            .iter()
            .position(|a| a == "--authtoken")
            .expect("the token is passed");
        assert_eq!(with[at + 1], "tok-123");
        let at = with
            .iter()
            .position(|a| a == "--domain")
            .expect("the domain is passed");
        assert_eq!(with[at + 1], "my.ngrok-free.dev");
        let without = ngrok_args("127.0.0.1:3199", "", "");
        assert!(
            !without
                .iter()
                .any(|a| a == "--authtoken" || a == "--domain"),
            "{without:?}"
        );
        assert_eq!(without[0], "http");
        assert_eq!(without[1], "http://127.0.0.1:3199");
    }
}
