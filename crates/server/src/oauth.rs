//! SPEC-015, second slice: OAuth 2.1 for MCP clients. The server is its own authorization server:
//! metadata, limited dynamic registration, the code flow with PKCE S256 only, the owner's consent
//! on the shell's card, access tokens as named tokens and refresh tokens that change on each use.

use crate::access::Access;
use crate::approval::Approvals;
use crate::files::{Files, Noted};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

const FILE: &str = "oauth.json";
const CODE_MS: u64 = 60_000;
const ACCESS_MS: u64 = 3_600_000;
const REFRESH_MS: u64 = 30 * 86_400_000;
const MOST_CLIENTS: usize = 100;
const REGISTRATIONS_PER_MIN: u64 = 10;
/// SPEC-017, third slice: the endpoints that a public tunnel exposes are limited too.
const AUTHORIZE_PER_MIN: u64 = 30;
const TOKEN_PER_MIN: u64 = 30;

/// One more request in a window of a minute; `true` when it is over `most`.
fn over(window: &Mutex<(u64, u64)>, most: u64) -> bool {
    let now = now_ms();
    let mut window = window.lock().unwrap_or_else(|e| e.into_inner());
    if now.saturating_sub(window.0) >= 60_000 {
        *window = (now, 0);
    }
    window.1 += 1;
    window.1 > most
}
/// The paths that need no key: clients find and use them before they have a token.
pub const OPEN: [&str; 6] = [
    "/.well-known/oauth-protected-resource",
    "/.well-known/oauth-protected-resource/mcp",
    "/.well-known/oauth-authorization-server",
    "/register",
    "/authorize",
    "/token",
];

fn now_ms() -> u64 {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MCP_ACCESS_NOW_MS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
    {
        return ms;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn digest(secret: &str) -> String {
    hex(&Sha256::digest(secret.as_bytes()))
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

fn random(bytes: usize) -> Option<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).ok()?;
    Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&buf))
}

fn loopback(host: &str) -> bool {
    let name = host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) {
            name
        } else {
            host
        }
    });
    name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost") || name == "[::1]"
}

/// FR-2: who the server is, from the Host the gate already let in. Loopback is `http`, every other
/// name (the tunnel, the names of ALLOWED_HOSTS) is `https`.
fn issuer(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1");
    let scheme = if loopback(host) { "http" } else { "https" };
    format!("{scheme}://{host}")
}

/// The `WWW-Authenticate` of a refused request while OAuth is on (FR-3).
pub fn challenge(headers: &HeaderMap) -> String {
    format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
        issuer(headers)
    )
}

fn form(raw: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(raw.as_bytes())
        .into_owned()
        .collect()
}

fn private(mut response: Response) -> Response {
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    response
}

fn error(status: StatusCode, code: &str, description: &str) -> Response {
    private(
        (
            status,
            Json(json!({ "error": code, "error_description": description })),
        )
            .into_response(),
    )
}

fn page(status: StatusCode, text: &str) -> Response {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>MCP Terminal</title><p>{}</p>",
        text.replace('&', "&amp;").replace('<', "&lt;")
    );
    private(
        (
            status,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            body,
        )
            .into_response(),
    )
}

/// FR-5: only loopback over `http`, or `https`, and no fragment.
fn redirect_allowed(uri: &str) -> bool {
    let Ok(url) = url::Url::parse(uri) else {
        return false;
    };
    if url.fragment().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        _ => false,
    }
}

/// FR-6: the registered address, exactly; a loopback one in any port (RFC 8252).
fn redirect_matches(registered: &str, given: &str) -> bool {
    if registered == given {
        return true;
    }
    let (Ok(a), Ok(b)) = (url::Url::parse(registered), url::Url::parse(given)) else {
        return false;
    };
    a.scheme() == "http"
        && b.scheme() == "http"
        && a.host_str() == b.host_str()
        && matches!(a.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        && a.path() == b.path()
        && a.query() == b.query()
}

struct Code {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    challenge: String,
    full: bool,
    expires: u64,
}

pub struct OAuth {
    dir: PathBuf,
    access: Arc<Access>,
    approvals: Approvals,
    files: Arc<Files>,
    /// `clients` and `refresh` as `oauth.json` keeps them.
    state: Mutex<Value>,
    codes: Mutex<HashMap<String, Code>>,
    registrations: Mutex<(u64, u64)>,
    authorizations: Mutex<(u64, u64)>,
    tokens: Mutex<(u64, u64)>,
    /// SPEC-015, third slice: client ID metadata documents (`CIMD=on`).
    documents: Option<crate::cimd::Documents>,
}

impl OAuth {
    pub fn open(
        dir: PathBuf,
        access: Arc<Access>,
        approvals: Approvals,
        files: Arc<Files>,
        cimd: bool,
    ) -> Result<Arc<Self>, &'static str> {
        fs::create_dir_all(&dir).map_err(|_| "The access folder cannot be made")?;
        let state = match fs::read_to_string(dir.join(FILE)) {
            Ok(text) => serde_json::from_str::<Value>(&text)
                .ok()
                .filter(|v| v["clients"].is_array() && v["refresh"].is_array())
                .ok_or("The OAuth store cannot be read")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                json!({ "version": 1, "clients": [], "refresh": [] })
            }
            Err(_) => return Err("The OAuth store cannot be read"),
        };
        Ok(Arc::new(Self {
            dir,
            access,
            approvals,
            files,
            state: Mutex::new(state),
            codes: Mutex::new(HashMap::new()),
            registrations: Mutex::new((0, 0)),
            authorizations: Mutex::new((0, 0)),
            tokens: Mutex::new((0, 0)),
            documents: cimd.then(crate::cimd::Documents::default),
        }))
    }
    fn save(&self, state: &Value) -> bool {
        let tmp = self.dir.join(format!("{FILE}.tmp"));
        fs::write(&tmp, state.to_string())
            .and_then(|()| fs::rename(&tmp, self.dir.join(FILE)))
            .is_ok()
    }
    fn audit(&self, action: &str, details: &[(&str, Noted<'_>)]) {
        self.files.audit(action, details);
    }
    fn client(&self, id: &str) -> Option<Value> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state["clients"]
            .as_array()?
            .iter()
            .find(|c| c["client_id"] == id)
            .cloned()
    }
    /// A pair of tokens for a client: the access token is a named token of kind `oauth`. On a
    /// refresh, the same named token `id` gets a fresh secret and expiry (SPEC-021-rooms-2 FR-16).
    fn pair(
        &self,
        client_id: &str,
        name: &str,
        full: bool,
        continuing: Option<(String, &str)>,
    ) -> Option<Value> {
        let (family, (secret, token_id)) = match continuing {
            Some((family, existing_id)) => (
                family,
                self.access
                    .refresh_oauth(existing_id, name, !full, ACCESS_MS)?,
            ),
            None => (random(12)?, self.access.issue(name, !full, ACCESS_MS)?),
        };
        let refresh = format!("mtr_{}", random(32)?);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();
        let mut next = state.clone();
        if let Some(list) = next["refresh"].as_array_mut() {
            list.retain(|r| r["expires_at_ms"].as_u64().is_some_and(|end| end > now));
            list.push(json!({
                "hash": digest(&refresh), "family": family, "client_id": client_id,
                "client_name": name, "full": full, "token_id": token_id,
                "expires_at_ms": now + REFRESH_MS, "used": false,
            }));
        }
        if !self.save(&next) {
            return None;
        }
        *state = next;
        Some(json!({
            "access_token": secret, "token_type": "Bearer", "expires_in": ACCESS_MS / 1000,
            "refresh_token": refresh, "scope": if full { "mcp:full" } else { "mcp:read" },
        }))
    }
}

pub fn routes(oauth: Arc<OAuth>) -> Router {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource))
        .route("/.well-known/oauth-authorization-server", get(server))
        .route("/register", post(register))
        .route("/authorize", get(authorize))
        .route("/token", post(token))
        .with_state(oauth)
}

async fn resource(headers: HeaderMap) -> Response {
    let base = issuer(&headers);
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": ["mcp:read", "mcp:full"],
        "bearer_methods_supported": ["header"],
    }))
    .into_response()
}

async fn server(State(o): State<Arc<OAuth>>, headers: HeaderMap) -> Response {
    let base = issuer(&headers);
    let mut metadata = json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["mcp:read", "mcp:full"],
    });
    if o.documents.is_some() {
        metadata["client_id_metadata_document_supported"] = json!(true);
    }
    Json(metadata).into_response()
}

/// FR-5: limited dynamic registration. It gives a `client_id` and nothing else.
async fn register(State(o): State<Arc<OAuth>>, Json(body): Json<Value>) -> Response {
    let now = now_ms();
    {
        let mut window = o.registrations.lock().unwrap_or_else(|e| e.into_inner());
        if now.saturating_sub(window.0) >= 60_000 {
            *window = (now, 0);
        }
        window.1 += 1;
        if window.1 > REGISTRATIONS_PER_MIN {
            return error(
                StatusCode::TOO_MANY_REQUESTS,
                "invalid_client_metadata",
                "Too many registrations",
            );
        }
    }
    let uris: Vec<String> = body["redirect_uris"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|u| u.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if uris.is_empty() || uris.len() > 10 || !uris.iter().all(|u| redirect_allowed(u)) {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "Only loopback http or https redirect URIs without a fragment",
        );
    }
    let method = body["token_endpoint_auth_method"]
        .as_str()
        .unwrap_or("none");
    if method != "none" {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "Only public clients (token_endpoint_auth_method none)",
        );
    }
    let name: String = body["client_name"]
        .as_str()
        .unwrap_or("MCP client")
        .trim()
        .chars()
        .take(64)
        .collect();
    let name = if name.is_empty() {
        "MCP client".to_owned()
    } else {
        name
    };
    let Some(id) = random(16) else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "No randomness",
        );
    };
    let client = json!({ "client_id": id, "client_name": name, "redirect_uris": uris, "created_at_ms": now });
    {
        let mut state = o.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = state.clone();
        let Some(list) = next["clients"].as_array_mut() else {
            return error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Store");
        };
        if list.len() >= MOST_CLIENTS {
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "Too many clients are registered",
            );
        }
        list.push(client);
        if !o.save(&next) {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "The OAuth store cannot be written",
            );
        }
        *state = next;
    }
    o.audit(
        "OAUTH_REGISTER",
        &[
            ("client_id", Noted::Text(&id)),
            ("name", Noted::Text(&name)),
        ],
    );
    private(
        (
            StatusCode::CREATED,
            Json(json!({
                "client_id": id, "client_name": name, "redirect_uris": uris,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"], "token_endpoint_auth_method": "none",
                "client_id_issued_at": now / 1000,
            })),
        )
            .into_response(),
    )
}

/// The resource a client asks for is this server (RFC 8707); none named is taken as this one.
fn ours(resource: Option<&String>, base: &str) -> bool {
    resource.is_none_or(|r| {
        let r = r.trim_end_matches('/');
        r == base || r == format!("{base}/mcp") || r == format!("{base}/sse")
    })
}

fn back(redirect: &str, pairs: &[(&str, &str)]) -> Response {
    let mut url = match url::Url::parse(redirect) {
        Ok(url) => url,
        Err(_) => return page(StatusCode::BAD_REQUEST, "Invalid redirect_uri"),
    };
    {
        let mut query = url.query_pairs_mut();
        for (k, v) in pairs {
            query.append_pair(k, v);
        }
    }
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(value) = HeaderValue::from_str(url.as_str()) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    private(response)
}

/// FR-6, FR-7: the code flow. The page waits for the owner's answer on the shell's card.
async fn authorize(State(o): State<Arc<OAuth>>, headers: HeaderMap, uri: Uri) -> Response {
    if over(&o.authorizations, AUTHORIZE_PER_MIN) {
        return page(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many authorization requests; try again in a minute",
        );
    }
    let q = form(uri.query().unwrap_or(""));
    let get = |k: &str| q.get(k).map(String::as_str).unwrap_or("");
    // SPEC-015, third slice: an https client_id is a metadata document, never a registration.
    let client = if crate::cimd::is_document(get("client_id")) {
        match &o.documents {
            Some(documents) => match documents.client(get("client_id")).await {
                Ok(client) => Some(client),
                Err(why) => {
                    o.audit(
                        "OAUTH_DOCUMENT_REFUSED",
                        &[
                            ("client_id", Noted::Text(get("client_id"))),
                            ("reason", Noted::Text(why)),
                        ],
                    );
                    return page(StatusCode::BAD_REQUEST, &format!("invalid_client: {why}"));
                }
            },
            None => None,
        }
    } else {
        o.client(get("client_id"))
    };
    let Some(client) = client else {
        return page(StatusCode::BAD_REQUEST, "Unknown client_id");
    };
    let redirect = get("redirect_uri").to_owned();
    let registered = client["redirect_uris"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !registered
        .iter()
        .filter_map(Value::as_str)
        .any(|r| redirect_matches(r, &redirect))
    {
        return page(
            StatusCode::BAD_REQUEST,
            "redirect_uri is not registered for this client",
        );
    }
    let state = get("state").to_owned();
    let fail = |code: &str, text: &str| {
        let mut pairs = vec![("error", code), ("error_description", text)];
        if !state.is_empty() {
            pairs.push(("state", state.as_str()));
        }
        back(&redirect, &pairs)
    };
    if get("response_type") != "code" {
        return fail("unsupported_response_type", "Only response_type=code");
    }
    let challenge = get("code_challenge").to_owned();
    if get("code_challenge_method") != "S256" || challenge.len() < 43 || challenge.len() > 128 {
        return fail(
            "invalid_request",
            "PKCE with code_challenge_method=S256 is required",
        );
    }
    let base = issuer(&headers);
    if !ours(q.get("resource"), &base) {
        return fail("invalid_target", "The resource is not this server");
    }
    let scopes: Vec<&str> = get("scope").split(' ').filter(|s| !s.is_empty()).collect();
    if scopes
        .iter()
        .any(|s| !matches!(*s, "mcp:read" | "mcp:full" | "offline_access"))
    {
        return fail("invalid_scope", "Scopes are mcp:read and mcp:full");
    }
    let full = scopes.contains(&"mcp:full");
    let name = client["client_name"]
        .as_str()
        .unwrap_or("MCP client")
        .to_owned();
    let origin = url::Url::parse(&redirect)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default();
    let summary = format!(
        "OAuth: {name} asks for access\nReturns to: {origin}\nResource: {base}/mcp\nRight: {}",
        if full {
            "mcp:full (everything the key may do)"
        } else {
            "mcp:read (tools without risk)"
        }
    );
    // The card names the domain of a document and warns when the code returns to this computer.
    let mut summary = summary;
    let mut label = name.clone();
    if client["document"] == true {
        let host = url::Url::parse(get("client_id"))
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        label = format!("{name} · {host}");
        summary.push_str(&format!(
            "
Client: {host}
Document: {}",
            get("client_id")
        ));
    }
    if url::Url::parse(&redirect).is_ok_and(|u| u.scheme() == "http") {
        summary.push_str(
            "
Warning: the code returns to this computer (loopback); any program on it could receive it",
        );
    }
    let allowed = o.approvals.consent(&o.files, &label, full, summary).await;
    let outcome = if allowed { "allow" } else { "deny" };
    o.audit(
        "OAUTH_CONSENT",
        &[
            ("client_id", Noted::Text(get("client_id"))),
            ("name", Noted::Text(&name)),
            ("outcome", Noted::Text(outcome)),
        ],
    );
    if !allowed {
        return fail("access_denied", "The owner did not allow access");
    }
    let Some(code) = random(32) else {
        return fail("server_error", "No randomness");
    };
    {
        let mut codes = o.codes.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();
        codes.retain(|_, c| c.expires > now);
        codes.insert(
            digest(&code),
            Code {
                client_id: get("client_id").to_owned(),
                client_name: name,
                redirect_uri: redirect.clone(),
                challenge,
                full,
                expires: now + CODE_MS,
            },
        );
    }
    let mut pairs = vec![("code", code.as_str())];
    if !state.is_empty() {
        pairs.push(("state", state.as_str()));
    }
    back(&redirect, &pairs)
}

/// FR-8, FR-9: a code or a refresh token for a pair of tokens.
async fn token(State(o): State<Arc<OAuth>>, headers: HeaderMap, body: Bytes) -> Response {
    if over(&o.tokens, TOKEN_PER_MIN) {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "invalid_request",
            "Too many token requests; try again in a minute",
        );
    }
    let f = form(&String::from_utf8_lossy(&body));
    let get = |k: &str| f.get(k).map(String::as_str).unwrap_or("");
    if !ours(f.get("resource"), &issuer(&headers)) {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "The resource is not this server",
        );
    }
    match get("grant_type") {
        "authorization_code" => {
            // One use: the code is taken out before anything is checked.
            let taken = o
                .codes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&digest(get("code")));
            let Some(code) = taken.filter(|c| c.expires > now_ms()) else {
                return error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "The code is unknown, used or expired",
                );
            };
            let verifier = get("code_verifier");
            let computed = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(Sha256::digest(verifier.as_bytes()));
            if code.client_id != get("client_id")
                || code.redirect_uri != get("redirect_uri")
                || !(43..=128).contains(&verifier.len())
                || !same(&computed, &code.challenge)
            {
                return error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "The code does not match",
                );
            }
            match o.pair(&code.client_id, &code.client_name, code.full, None) {
                Some(pair) => {
                    o.audit(
                        "OAUTH_TOKEN",
                        &[
                            ("client_id", Noted::Text(&code.client_id)),
                            ("name", Noted::Text(&code.client_name)),
                        ],
                    );
                    private(Json(pair).into_response())
                }
                None => error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    "The token cannot be stored",
                ),
            }
        }
        "refresh_token" => {
            let given = digest(get("refresh_token"));
            let now = now_ms();
            let record = {
                let state = o.state.lock().unwrap_or_else(|e| e.into_inner());
                state["refresh"].as_array().and_then(|list| {
                    list.iter()
                        .find(|r| same(r["hash"].as_str().unwrap_or_default(), &given))
                        .cloned()
                })
            };
            let Some(record) = record.filter(|r| r["client_id"] == get("client_id")) else {
                return error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "The refresh token is unknown",
                );
            };
            let family = record["family"].as_str().unwrap_or_default().to_owned();
            let name = record["client_name"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let token_id = record["token_id"].as_str().unwrap_or_default();
            let reused = record["used"] == true;
            let stale = record["expires_at_ms"]
                .as_u64()
                .is_none_or(|end| end <= now)
                || o.access.revoked(token_id);
            if reused || stale {
                // A refresh token used twice was stolen or replayed: the whole chain goes (FR-9).
                o.end_family(&family);
                if reused {
                    o.audit(
                        "OAUTH_REFRESH_REUSE",
                        &[
                            ("client_id", Noted::Text(get("client_id"))),
                            ("name", Noted::Text(&name)),
                        ],
                    );
                }
                return error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "The refresh token is no longer valid",
                );
            }
            o.mark_used(&given);
            let full = record["full"] == true;
            match o.pair(get("client_id"), &name, full, Some((family, token_id))) {
                Some(pair) => {
                    o.audit(
                        "OAUTH_REFRESH",
                        &[
                            ("client_id", Noted::Text(get("client_id"))),
                            ("name", Noted::Text(&name)),
                        ],
                    );
                    private(Json(pair).into_response())
                }
                None => error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    "The token cannot be stored",
                ),
            }
        }
        _ => error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "Only authorization_code and refresh_token",
        ),
    }
}

impl OAuth {
    fn mark_used(&self, hash: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = state.clone();
        for r in next["refresh"].as_array_mut().into_iter().flatten() {
            if r["hash"] == hash {
                r["used"] = json!(true);
            }
        }
        if self.save(&next) {
            *state = next;
        }
    }
    /// Every refresh token of `family` is used up and every access token of it revoked.
    fn end_family(&self, family: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = state.clone();
        for r in next["refresh"].as_array_mut().into_iter().flatten() {
            if r["family"] == family {
                r["used"] = json!(true);
                self.access
                    .revoke_quietly(r["token_id"].as_str().unwrap_or_default());
            }
        }
        if self.save(&next) {
            *state = next;
        }
    }
}
