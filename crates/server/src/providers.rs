//! SPEC-022 FR-2: the model providers of the owner, for the sub-agents.
//!
//! The owner gives a provider in the shell: an identifier, an address that speaks the OpenAI
//! protocol, the models it may be asked for, and a key. The key goes to the Windows Credential
//! Manager and nowhere else: this file keeps the identifier, the address and the models, never the
//! key, and no answer, log or message carries it. An agent sees only the identifiers and the
//! models ([`Providers::for_agents`]).

use mcp_terminal_handles::credential;
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

const FILE: &str = "providers.json";
/// Providers kept at once, models of one provider, and the length of a name or an address.
const MOST: usize = 16;
const MODELS_MOST: usize = 32;
const MODEL_LEN: usize = 100;
const ID_LEN: usize = 32;
const URL_LEN: usize = 300;

/// The tool of an agent that lists the providers.
pub const TOOL: &str = "agent_providers";

#[derive(Clone, Debug, PartialEq)]
struct Provider {
    id: String,
    base_url: String,
    models: Vec<String>,
}

pub struct Providers {
    /// Where the list is kept; `None` keeps it in memory only (no `LOCALAPPDATA`).
    file: Option<PathBuf>,
    /// Tells the keys of a test apart from each other and from the real ones of the owner.
    tag: String,
    list: Mutex<Vec<Provider>>,
}

/// `%LOCALAPPDATA%\MCP Terminal Data\providers.json`.
pub fn default_file() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty())?;
    Some(Path::new(&base).join("MCP Terminal Data").join(FILE))
}

fn fail(code: &str, message: &str) -> Value {
    json!({ "ok": false, "error": code, "message": message })
}

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id.len() <= ID_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// An address of the owner: `https`, or `http` only for this computer; no name, password, query or
/// fragment, which are places a key could be put.
fn valid_url(text: &str) -> bool {
    if text.len() > URL_LEN {
        return false;
    }
    let Ok(url) = url::Url::parse(text) else {
        return false;
    };
    let local = matches!(
        url.host(),
        Some(url::Host::Domain("localhost")) | Some(url::Host::Ipv4(_)) | Some(url::Host::Ipv6(_))
    ) && match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => true,
    };
    (url.scheme() == "https" || (url.scheme() == "http" && local))
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn valid_model(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MODEL_LEN
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= credential::MOST_BYTES
        && !key.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Providers {
    /// The providers an earlier run kept in `file`. A file that cannot be read is put aside as
    /// `providers.json.bad` and the list starts empty; the keys stay in the Credential Manager.
    pub fn open(file: Option<PathBuf>, tag: Option<String>) -> Self {
        let list = file.as_deref().map(load).unwrap_or_default();
        Self {
            file,
            tag: tag.unwrap_or_default(),
            list: Mutex::new(list),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Provider>> {
        self.list.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Where the key of `id` is kept in the Credential Manager.
    fn target(&self, id: &str) -> String {
        if self.tag.is_empty() {
            format!("MCP Terminal/provider/{id}")
        } else {
            format!("MCP Terminal/provider/{}/{id}", self.tag)
        }
    }

    fn save(&self, list: &[Provider]) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let rows: Vec<Value> = list
            .iter()
            .map(|p| json!({ "id": p.id, "base_url": p.base_url, "models": p.models }))
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "providers": rows }))
            .map_err(io::Error::other)?;
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let next = file.with_extension("json.next");
        fs::write(&next, text)?;
        fs::rename(&next, file)
    }

    fn row(&self, p: &Provider) -> Value {
        let has_key = credential::read(&self.target(&p.id)).is_ok_and(|k| k.is_some());
        json!({ "id": p.id, "base_url": p.base_url, "models": p.models, "has_key": has_key })
    }

    /// What an agent may see: the identifiers and the models, never an address or a key.
    pub fn for_agents(&self) -> String {
        let rows: Vec<Value> = self
            .lock()
            .iter()
            .map(|p| json!({ "id": p.id, "models": p.models }))
            .collect();
        json!({ "providers": rows }).to_string()
    }

    /// One command of the owner from the shell, answered as `provider:result`.
    pub fn command(&self, frame: &Value) -> Value {
        let mut answer = match frame["type"].as_str() {
            Some("provider:set") => self.set(frame),
            Some("provider:remove") => self.remove(frame),
            Some("provider:list") => {
                let rows: Vec<Value> = self.lock().iter().map(|p| self.row(p)).collect();
                json!({ "ok": true, "providers": rows })
            }
            _ => fail("INVALID", "Unknown provider command"),
        };
        answer["type"] = json!("provider:result");
        answer["request_id"] = frame["request_id"].clone();
        answer
    }

    fn set(&self, frame: &Value) -> Value {
        let id = frame["id"].as_str().unwrap_or("");
        let base_url = frame["base_url"].as_str().unwrap_or("");
        let key = frame["key"].as_str().filter(|k| !k.is_empty());
        let models: Option<Vec<String>> = match frame.get("models") {
            None | Some(Value::Null) => Some(Vec::new()),
            Some(Value::Array(rows)) if rows.len() <= MODELS_MOST => rows
                .iter()
                .map(|m| m.as_str().filter(|m| valid_model(m)).map(str::to_owned))
                .collect(),
            _ => None,
        };
        let Some(models) = models else {
            return fail("INVALID", "The models are up to 32 names without spaces");
        };
        if !valid_id(id) {
            return fail(
                "INVALID",
                "The name is 1 to 32 signs: small letters, digits, - and _",
            );
        }
        if !valid_url(base_url) {
            return fail(
                "INVALID",
                "The address is https, or http for this computer only",
            );
        }
        if key.is_some_and(|k| !valid_key(k)) {
            return fail("INVALID", "The key has no spaces and is at most 2560 bytes");
        }
        let mut list = self.lock();
        let known = list.iter().position(|p| p.id == id);
        if known.is_none() && key.is_none() {
            return fail("INVALID", "A new provider needs a key");
        }
        if known.is_none() && list.len() >= MOST {
            return fail("LIMIT", "There are already 16 providers");
        }
        if let Some(key) = key
            && credential::write(&self.target(id), key).is_err()
        {
            return fail("KEYS_FAILED", "The Credential Manager did not take the key");
        }
        let provider = Provider {
            id: id.to_owned(),
            base_url: base_url.to_owned(),
            models,
        };
        let before = list.clone();
        match known {
            Some(at) => list[at] = provider.clone(),
            None => list.push(provider.clone()),
        }
        if self.save(&list).is_err() {
            *list = before;
            if known.is_none() {
                let _ = credential::delete(&self.target(id));
            }
            return fail("SAVE_FAILED", "The list of providers was not saved");
        }
        json!({ "ok": true, "provider": self.row(&provider) })
    }

    fn remove(&self, frame: &Value) -> Value {
        let id = frame["id"].as_str().unwrap_or("");
        let mut list = self.lock();
        let Some(at) = list.iter().position(|p| p.id == id) else {
            return fail("NOT_FOUND", "No such provider");
        };
        if credential::delete(&self.target(id)).is_err() {
            return fail(
                "KEYS_FAILED",
                "The Credential Manager did not forget the key",
            );
        }
        let before = list.clone();
        list.remove(at);
        if self.save(&list).is_err() {
            *list = before;
            return fail("SAVE_FAILED", "The list of providers was not saved");
        }
        json!({ "ok": true })
    }
}

fn load(file: &Path) -> Vec<Provider> {
    let Ok(bytes) = fs::read(file) else {
        return Vec::new();
    };
    let rows = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v["providers"].as_array().cloned());
    let Some(rows) = rows else {
        let _ = fs::rename(file, file.with_extension("json.bad"));
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let id = row["id"].as_str().filter(|id| valid_id(id))?;
            let base_url = row["base_url"].as_str().filter(|u| valid_url(u))?;
            let models = row["models"]
                .as_array()?
                .iter()
                .filter_map(|m| m.as_str().filter(|m| valid_model(m)))
                .map(str::to_owned)
                .collect();
            Some(Provider {
                id: id.to_owned(),
                base_url: base_url.to_owned(),
                models,
            })
        })
        .take(MOST)
        .collect()
}
