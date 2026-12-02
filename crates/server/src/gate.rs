use crate::files::Files;
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use mcp_terminal_core::{Workspace, text};
use serde_json::json;
use std::{
    env,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use subtle::ConstantTimeEq;

#[derive(Clone)]
pub struct Gate {
    key: Arc<str>,
    pub hosts: Vec<String>,
}
pub struct Settings {
    pub port: u16,
    pub gate: Gate,
    /// The file tools, with everything they may and may not touch.
    pub files: Files,
    /// How many legacy event streams may be open at once.
    pub streams: usize,
}
fn value(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_owned())
}
/// A limit as the TS server reads one: `parseInt(value, 10)` when positive, otherwise the default.
fn positive(raw: Option<&str>, default: u64) -> u64 {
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
impl Settings {
    pub fn read() -> Result<Self, &'static str> {
        if value("MCP_CONTROL", "") != "stdio" {
            return Err("This development server requires a private desktop control pipe");
        }
        if value("HOST", "127.0.0.1") != "127.0.0.1" {
            return Err("This slice supports only the IPv4 loopback host");
        }
        let port = value("PORT", "")
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or("An explicit nonzero local port is required")?;
        if !value("FULL_ACCESS", "false").eq_ignore_ascii_case("false")
            || !value("TUNNEL_PROVIDER", "none").eq_ignore_ascii_case("none")
            || !value("NGROK_ENABLED", "false").eq_ignore_ascii_case("false")
            || !value("AUTH_METHODS", "bearer")
                .trim()
                .eq_ignore_ascii_case("bearer")
        {
            return Err("Unsupported access, tunnel or auth mode for the local migration slice");
        }
        let key = env::var("MCP_API_KEY").map_err(|_| "Missing test credential")?;
        if key.len() < 32 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("A printable test credential of at least 32 characters is required");
        }
        let root = value("FILES_ROOT", "");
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
        let mut hosts = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        if let Ok(allow) = env::var("ALLOWED_HOSTS") {
            if !allow.trim().is_empty() {
                hosts.retain(|h| allow.split(';').any(|a| h.eq_ignore_ascii_case(a.trim())));
            }
        }
        if hosts.is_empty() {
            return Err("No permitted local Host remains");
        }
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
        .filter_map(|k| env::var(k).ok())
        .map(|s| s.trim().to_owned())
        .collect();
        if let Ok(v) = env::var("BASIC_AUTH_PASSWORD") {
            other.push(v)
        }
        let mut private: Vec<&str> = other.iter().map(String::as_str).collect();
        private.push(&key);
        let workspace = Workspace::new(&root, &value("DISABLED_TOOLS", ""), &private);
        // What belongs to the server itself. The environment file is located, never read.
        let home = env::current_dir()
            .ok()
            .and_then(|dir| dir.into_os_string().into_string().ok())
            .ok_or("The working directory must be representable as text")?;
        let named = |key: &str| value(key, "").trim_matches(text::js_space).to_owned();
        let files = Files::new(
            workspace,
            home,
            &named("DOTENV_PATH"),
            &named("AUDIT_LOG_FILE"),
            &value("PROTECTED_PATHS", ""),
            positive(env::var("MAX_FILE_BYTES").ok().as_deref(), 10_485_760),
        );
        Ok(Self {
            port,
            gate: Gate {
                key: Arc::from(key),
                hosts,
            },
            files,
            streams: stream_limit(env::var("MAX_SSE_SESSIONS").ok().as_deref()),
        })
    }
}
fn reject(code: StatusCode, message: &'static str) -> Response {
    (code, Json(json!({"error":message}))).into_response()
}
pub async fn authorize(State(gate): State<Gate>, req: Request, next: Next) -> Response {
    let h = req.headers();
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if h.get_all(header::HOST).iter().count() != 1
        || !gate.hosts.iter().any(|a| a.eq_ignore_ascii_case(host))
    {
        return reject(
            StatusCode::MISDIRECTED_REQUEST,
            "Host header is not allowed",
        );
    }
    if let Some(origin) = h.get(header::ORIGIN) {
        if h.get_all(header::ORIGIN).iter().count() != 1
            || origin
                .to_str()
                .ok()
                .is_none_or(|v| !v.eq_ignore_ascii_case(&format!("http://{host}")))
        {
            return reject(StatusCode::FORBIDDEN, "Origin is not allowed");
        }
    }
    if req.uri().path() != "/health" {
        let bearer = h
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split_once(' '))
            .filter(|(k, _)| k.eq_ignore_ascii_case("bearer"))
            .map(|(_, v)| v.trim_start())
            .unwrap_or("");
        let alt = h
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let matched = gate.key.as_bytes().ct_eq(bearer.as_bytes())
            | gate.key.as_bytes().ct_eq(alt.as_bytes());
        if !bool::from(matched) {
            let mut r = reject(StatusCode::UNAUTHORIZED, "Unauthorized");
            r.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer realm=\"notion-terminal-mcp\""),
            );
            return r;
        }
    }
    next.run(req).await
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
}
