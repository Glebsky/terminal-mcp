//! SPEC-015: named access tokens. Each client gets its own token with a name, a right (`read` or
//! `full`), a limit per minute and maybe an end. Only the SHA-256 of a token is kept; the token
//! itself is told once, to the shell that made it.

use crate::files::{Files, Noted};
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

const WINDOW_MS: u64 = 60_000;
const DEFAULT_LIMIT: u64 = 1200;
const MOST_LIMIT: u64 = 100_000;
const FILE: &str = "tokens.json";
/// How long an ended OAuth access token is kept: a little past its refresh token.
const KEEP_OAUTH_MS: u64 = 31 * 86_400_000;

/// Who a request came in as.
#[derive(Clone, Debug)]
pub struct Principal {
    pub id: String,
    pub name: String,
    /// `read`: only the tools without risk (SPEC-013).
    pub read_only: bool,
    /// The old `MCP_API_KEY`, kept as a way in by the owner's decision.
    pub legacy: bool,
    /// An access token of an OAuth client (SPEC-015, second slice): only in the Authorization header.
    pub oauth: bool,
}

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

/// Where the tokens live: `%LOCALAPPDATA%\MCP Terminal Data\access` (FR-3).
pub fn default_dir() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("MCP_ACCESS_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let base = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty())?;
    Some(Path::new(&base).join("MCP Terminal Data").join("access"))
}

pub struct Access {
    dir: Option<PathBuf>,
    tokens: Mutex<Vec<Value>>,
    /// Requests of each token in its current minute: the start of the minute and the count.
    usage: Mutex<HashMap<String, (u64, u64)>>,
    files: OnceLock<Arc<Files>>,
}

impl Access {
    pub fn off() -> Arc<Self> {
        Arc::new(Self {
            dir: None,
            tokens: Mutex::new(Vec::new()),
            usage: Mutex::new(HashMap::new()),
            files: OnceLock::new(),
        })
    }
    /// The tokens kept in `dir`. A file that is there and cannot be read stops the server (FR-3).
    pub fn open(dir: PathBuf) -> Result<Arc<Self>, &'static str> {
        fs::create_dir_all(&dir).map_err(|_| "The access folder cannot be made")?;
        let tokens = match fs::read_to_string(dir.join(FILE)) {
            Ok(text) => serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["tokens"].as_array().cloned())
                .ok_or("The token store cannot be read")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return Err("The token store cannot be read"),
        };
        Ok(Arc::new(Self {
            dir: Some(dir),
            tokens: Mutex::new(tokens),
            usage: Mutex::new(HashMap::new()),
            files: OnceLock::new(),
        }))
    }
    pub fn on(&self) -> bool {
        self.dir.is_some()
    }
    /// The files, for the audit records of the tokens.
    pub fn attach(&self, files: Arc<Files>) {
        let _ = self.files.set(files);
    }
    /// SPEC-021: an audit record of the rooms, beside the tokens' own.
    pub fn note(&self, action: &str, details: &[(&str, Noted<'_>)]) {
        self.audit(action, details);
    }
    /// SPEC-021: a live named token by id: `(name, full right, OAuth)`.
    pub fn named(&self, id: &str) -> Option<(String, bool, bool)> {
        let now = now_ms();
        let tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens
            .iter()
            .find(|t| t["id"] == id && Self::live(t, now))
            .map(|t| {
                (
                    t["name"].as_str().unwrap_or_default().to_owned(),
                    t["scope"] == "full",
                    t["kind"] == "oauth",
                )
            })
    }
    fn audit(&self, action: &str, details: &[(&str, Noted<'_>)]) {
        if let Some(files) = self.files.get() {
            files.audit(action, details);
        }
    }
    fn live(token: &Value, now: u64) -> bool {
        token["revoked_at_ms"].is_null()
            && token["expires_at_ms"].as_u64().is_none_or(|end| now < end)
    }
    /// The token `secret` stands for, while it is live. Every kept hash is compared, in constant time.
    pub fn find(&self, secret: &str) -> Option<Principal> {
        if !self.on() || secret.is_empty() {
            return None;
        }
        let given = digest(secret);
        let now = now_ms();
        let tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let mut found = None;
        for token in tokens.iter() {
            let kept = token["hash"].as_str().unwrap_or_default();
            let equal =
                kept.len() == given.len() && bool::from(kept.as_bytes().ct_eq(given.as_bytes()));
            if equal && Self::live(token, now) {
                found = Some(Principal {
                    id: token["id"].as_str().unwrap_or_default().to_owned(),
                    name: token["name"].as_str().unwrap_or_default().to_owned(),
                    read_only: token["scope"] != "full",
                    legacy: false,
                    oauth: token["kind"] == "oauth",
                });
            }
        }
        found
    }
    /// Whether the token `id` is still live: a revoked or ended token stops at once (FR-8).
    pub fn still(&self, id: &str) -> bool {
        let now = now_ms();
        let tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens.iter().any(|t| t["id"] == id && Self::live(t, now))
    }
    /// One request of `who` (FR-7): `Err(seconds)` once its limit for this minute is spent.
    pub fn spend(&self, who: &Principal) -> Result<(), u64> {
        let limit = {
            let tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
            tokens
                .iter()
                .find(|t| t["id"] == who.id.as_str())
                .and_then(|t| t["limit_per_min"].as_u64())
                .unwrap_or(DEFAULT_LIMIT)
        };
        let now = now_ms();
        let mut usage = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        let entry = usage.entry(who.id.clone()).or_insert((now, 0));
        if now.saturating_sub(entry.0) >= WINDOW_MS {
            *entry = (now, 0);
        }
        entry.1 += 1;
        let first = entry.1 == 1;
        // FR-5: the old key has no limit of its own; its use is still told once a minute.
        if who.legacy {
            drop(usage);
            if first {
                self.audit(
                    "TOKEN_USED",
                    &[
                        ("id", Noted::Text(&who.id)),
                        ("name", Noted::Text(&who.name)),
                    ],
                );
            }
            return Ok(());
        }
        if entry.1 > limit {
            let left = (entry.0 + WINDOW_MS).saturating_sub(now);
            drop(usage);
            self.audit(
                "TOKEN_LIMITED",
                &[
                    ("id", Noted::Text(&who.id)),
                    ("name", Noted::Text(&who.name)),
                ],
            );
            return Err(left.div_ceil(1000).max(1));
        }
        drop(usage);
        if first {
            self.audit(
                "TOKEN_USED",
                &[
                    ("id", Noted::Text(&who.id)),
                    ("name", Noted::Text(&who.name)),
                ],
            );
        }
        Ok(())
    }
    /// A refusal by right, with the name of the token (FR-9).
    pub fn refused(&self, who: &Principal, tool: &str) {
        self.audit(
            "TOKEN_SCOPE_DENIED",
            &[
                ("id", Noted::Text(&who.id)),
                ("name", Noted::Text(&who.name)),
                ("tool", Noted::Text(tool)),
            ],
        );
    }
    fn save(&self, tokens: &[Value]) -> Result<(), &'static str> {
        let Some(dir) = &self.dir else {
            return Err("Access tokens are off");
        };
        let text = json!({ "version": 1, "tokens": tokens }).to_string();
        let tmp = dir.join(format!("{FILE}.tmp"));
        fs::write(&tmp, text)
            .and_then(|()| fs::rename(&tmp, dir.join(FILE)))
            .map_err(|_| "The token store cannot be written")
    }
    fn public(token: &Value) -> Value {
        json!({
            "id": token["id"], "name": token["name"], "scope": token["scope"],
            "kind": token["kind"].as_str().unwrap_or("named"),
            "limit_per_min": token["limit_per_min"], "created_at_ms": token["created_at_ms"],
            "expires_at_ms": token["expires_at_ms"], "revoked_at_ms": token["revoked_at_ms"],
            "live": Self::live(token, now_ms()),
        })
    }
    /// FR-10: one command of the shell, answered as `token:result`.
    pub fn command(&self, frame: &Value) -> Value {
        let mut answer = if !self.on() {
            json!({ "ok": false, "error": "OFF", "message": "Access tokens are off (ACCESS_TOKENS=off)" })
        } else {
            match frame["type"].as_str() {
                Some("token:list") => {
                    let tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
                    json!({ "ok": true, "tokens": tokens.iter().map(Self::public).collect::<Vec<_>>() })
                }
                Some("token:create") => self.create(frame),
                Some("token:revoke") => self.revoke(frame["id"].as_str().unwrap_or_default()),
                _ => json!({ "ok": false, "error": "INVALID", "message": "Unknown token command" }),
            }
        };
        answer["type"] = json!("token:result");
        answer["request_id"] = frame["request_id"].clone();
        answer
    }
    fn create(&self, frame: &Value) -> Value {
        let name = frame["name"].as_str().unwrap_or_default().trim().to_owned();
        if name.is_empty() || name.chars().count() > 64 {
            return json!({ "ok": false, "error": "INVALID", "message": "name must be 1 to 64 characters" });
        }
        let scope = match frame["scope"].as_str() {
            Some("read") => "read",
            Some("full") => "full",
            _ => {
                return json!({ "ok": false, "error": "INVALID", "message": "scope must be read or full" });
            }
        };
        let limit = frame["limit_per_min"].as_u64().unwrap_or(DEFAULT_LIMIT);
        if !(1..=MOST_LIMIT).contains(&limit) {
            return json!({ "ok": false, "error": "INVALID", "message": "limit_per_min must be 1 to 100000" });
        }
        let now = now_ms();
        let expires = frame["expires_in_days"]
            .as_u64()
            .filter(|d| *d > 0)
            .map(|d| now + d.min(3650) * 86_400_000);
        let mut random = [0u8; 48];
        if getrandom::fill(&mut random).is_err() {
            return json!({ "ok": false, "error": "FAILED", "message": "No randomness for a token" });
        }
        let secret = format!(
            "mt_{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&random[..32])
        );
        let id = hex(&random[32..]);
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        if tokens
            .iter()
            .any(|t| t["name"] == name.as_str() && t["kind"] != "oauth" && Self::live(t, now))
        {
            return json!({ "ok": false, "error": "TAKEN", "message": "A live token already has this name" });
        }
        let token = json!({
            "id": id, "name": name, "hash": digest(&secret), "scope": scope,
            "limit_per_min": limit, "created_at_ms": now, "expires_at_ms": expires,
            "revoked_at_ms": null,
        });
        let mut next = tokens.clone();
        next.push(token.clone());
        if let Err(message) = self.save(&next) {
            return json!({ "ok": false, "error": "FAILED", "message": message });
        }
        *tokens = next;
        drop(tokens);
        self.audit(
            "TOKEN_CREATE",
            &[
                ("id", Noted::Text(&id)),
                ("name", Noted::Text(&name)),
                ("scope", Noted::Text(scope)),
            ],
        );
        json!({ "ok": true, "token": Self::public(&token), "secret": secret })
    }
    /// SPEC-015 FR-8: the access token of an OAuth client, a named token of kind `oauth` that ends
    /// in `ttl_ms`. Ended OAuth tokens are pruned as new ones come.
    pub fn issue(&self, name: &str, read_only: bool, ttl_ms: u64) -> Option<(String, String)> {
        if !self.on() {
            return None;
        }
        let mut random = [0u8; 48];
        getrandom::fill(&mut random).ok()?;
        let secret = format!(
            "mt_{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&random[..32])
        );
        let id = hex(&random[32..]);
        let now = now_ms();
        let scope = if read_only { "read" } else { "full" };
        let token = json!({
            "id": id, "name": name, "kind": "oauth", "hash": digest(&secret), "scope": scope,
            "limit_per_min": DEFAULT_LIMIT, "created_at_ms": now, "expires_at_ms": now + ttl_ms,
            "revoked_at_ms": null,
        });
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let mut next: Vec<Value> = tokens
            .iter()
            .filter(|t| {
                t["kind"] != "oauth"
                    || t["expires_at_ms"]
                        .as_u64()
                        .is_some_and(|end| end + KEEP_OAUTH_MS > now)
            })
            .cloned()
            .collect();
        next.push(token);
        self.save(&next).ok()?;
        *tokens = next;
        drop(tokens);
        self.audit(
            "TOKEN_CREATE",
            &[
                ("id", Noted::Text(&id)),
                ("name", Noted::Text(name)),
                ("scope", Noted::Text(scope)),
                ("kind", Noted::Text("oauth")),
            ],
        );
        Some((secret, id))
    }
    /// SPEC-015 FR-9, SPEC-021-rooms-2 FR-16: rotates the access secret and expiry of an existing
    /// unrevoked `oauth` named token `id` so hourly OAuth refresh keeps the same token identity
    /// while `token:revoke` stops both access and refresh at once.
    pub fn refresh_oauth(
        &self,
        id: &str,
        name: &str,
        read_only: bool,
        ttl_ms: u64,
    ) -> Option<(String, String)> {
        if !self.on() || id.is_empty() {
            return None;
        }
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).ok()?;
        let secret = format!(
            "mt_{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random)
        );
        let now = now_ms();
        let scope = if read_only { "read" } else { "full" };
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        if tokens
            .iter()
            .any(|t| t["id"] == id && !t["revoked_at_ms"].is_null())
        {
            return None;
        }
        let mut next: Vec<Value> = tokens
            .iter()
            .filter(|t| {
                t["id"] == id
                    || t["kind"] != "oauth"
                    || t["expires_at_ms"]
                        .as_u64()
                        .is_some_and(|end| end + KEEP_OAUTH_MS > now)
            })
            .cloned()
            .collect();
        if let Some(existing) = next.iter_mut().find(|t| t["id"] == id) {
            existing["name"] = json!(name);
            existing["kind"] = json!("oauth");
            existing["hash"] = json!(digest(&secret));
            existing["scope"] = json!(scope);
            existing["expires_at_ms"] = json!(now + ttl_ms);
        } else {
            next.push(json!({
                "id": id, "name": name, "kind": "oauth", "hash": digest(&secret), "scope": scope,
                "limit_per_min": DEFAULT_LIMIT, "created_at_ms": now, "expires_at_ms": now + ttl_ms,
                "revoked_at_ms": null,
            }));
        }
        self.save(&next).ok()?;
        *tokens = next;
        drop(tokens);
        Some((secret, id.to_owned()))
    }
    /// Whether the owner revoked the token `id`; an ended or pruned one is not revoked.
    pub fn revoked(&self, id: &str) -> bool {
        let tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens
            .iter()
            .any(|t| t["id"] == id && !t["revoked_at_ms"].is_null())
    }
    /// The end of an OAuth chain (FR-9): the token stops, with no answer to give.
    pub fn revoke_quietly(&self, id: &str) {
        let _ = self.revoke(id);
    }
    fn revoke(&self, id: &str) -> Value {
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let Some(at) = tokens.iter().position(|t| t["id"] == id) else {
            return json!({ "ok": false, "error": "MISSING", "message": "No such token" });
        };
        if !tokens[at]["revoked_at_ms"].is_null() {
            return json!({ "ok": true, "token": Self::public(&tokens[at]) });
        }
        let mut next = tokens.clone();
        next[at]["revoked_at_ms"] = json!(now_ms());
        if let Err(message) = self.save(&next) {
            return json!({ "ok": false, "error": "FAILED", "message": message });
        }
        *tokens = next;
        let (public, name) = (
            Self::public(&tokens[at]),
            tokens[at]["name"].as_str().unwrap_or_default().to_owned(),
        );
        drop(tokens);
        self.audit(
            "TOKEN_REVOKE",
            &[("id", Noted::Text(id)), ("name", Noted::Text(&name))],
        );
        json!({ "ok": true, "token": public })
    }
}
