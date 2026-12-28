//! SPEC-022 FR-2: the model providers of the owner, for the sub-agents.
//!
//! The owner gives a provider in the shell: an identifier, an address that speaks the OpenAI
//! protocol, the models it may be asked for, and a key. The key goes to the Windows Credential
//! Manager and nowhere else: this file keeps the identifier, the address and the models, never the
//! key, and no answer, log or message carries it. An agent sees only the identifiers and the
//! models ([`Providers::for_agents`]).

use mcp_terminal_core::route::{Kind, Model, Router, Service};
use mcp_terminal_handles::credential;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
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
/// The most a limit of requests or answers may be; 0 is no limit.
const LIMIT_MOST: u64 = 1_000_000;

/// The tool of an agent that lists the providers.
pub const TOOL: &str = "agent_providers";

#[derive(Clone, Debug, PartialEq)]
struct Provider {
    id: String,
    base_url: String,
    models: Vec<Model>,
    /// FR-15: requests a minute and an hour, 0 without a limit.
    rpm: u32,
    rph: u32,
}

#[derive(Clone, Default)]
struct Kept {
    list: Vec<Provider>,
    /// FR-15: answers an hour of all rooms together, 0 without a limit.
    answers_per_hour: u32,
}

pub struct Providers {
    /// Where the list is kept; `None` keeps it in memory only (no `LOCALAPPDATA`).
    file: Option<PathBuf>,
    /// Tells the keys of a test apart from each other and from the real ones of the owner.
    tag: String,
    kept: Mutex<Kept>,
    /// FR-14, FR-15: pauses and counted requests; in memory only.
    router: Mutex<Router>,
    /// FR-14: what the owner has to repair, by provider.
    troubles: Mutex<BTreeMap<String, &'static str>>,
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

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Quick => "quick",
        Kind::Review => "review",
        Kind::Writing => "writing",
    }
}

/// A model as the owner gives it and the file keeps it: its name, or an object with the name, the
/// tasks it is for and whether it calls tools (FR-13).
fn read_model(row: &Value) -> Option<Model> {
    let name = row.as_str().or_else(|| row["name"].as_str())?;
    let mut kinds = Vec::new();
    if let Some(given) = row.get("kinds").filter(|v| !v.is_null()) {
        for kind in given.as_array()? {
            let kind = match kind.as_str()? {
                "quick" => Kind::Quick,
                "review" => Kind::Review,
                "writing" => Kind::Writing,
                _ => return None,
            };
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    let tools = match row.get("tools") {
        None | Some(Value::Null) => None,
        Some(given) => Some(given.as_bool()?),
    };
    valid_model(name).then(|| Model {
        name: name.to_owned(),
        kinds,
        tools,
    })
}

fn show_model(model: &Model) -> Value {
    if model.kinds.is_empty() && model.tools.is_none() {
        return json!(model.name);
    }
    let mut row = json!({ "name": model.name });
    if !model.kinds.is_empty() {
        row["kinds"] = model.kinds.iter().map(|k| kind_name(*k)).collect();
    }
    if let Some(tools) = model.tools {
        row["tools"] = json!(tools);
    }
    row
}

fn show_models(models: &[Model]) -> Value {
    models.iter().map(show_model).collect()
}

/// A limit; nothing given is 0, no limit.
fn read_limit(given: &Value) -> Option<u32> {
    if given.is_null() {
        return Some(0);
    }
    let limit = given.as_u64().filter(|n| *n <= LIMIT_MOST)?;
    u32::try_from(limit).ok()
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
        let kept = file.as_deref().map(load).unwrap_or_default();
        Self {
            file,
            tag: tag.unwrap_or_default(),
            kept: Mutex::new(kept),
            router: Mutex::default(),
            troubles: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn router(&self) -> std::sync::MutexGuard<'_, Router> {
        self.router.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn troubles(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, &'static str>> {
        self.troubles.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// FR-14: the hint the owner sees at a provider; `None` takes it away.
    /// The hint of a provider that was refused (a key or an address), if any provider has one.
    pub fn any_hint(&self) -> Option<&'static str> {
        self.troubles().values().next().copied()
    }

    pub fn trouble(&self, id: &str, hint: Option<&'static str>) {
        match hint {
            Some(hint) => self.troubles().insert(id.to_owned(), hint),
            None => self.troubles().remove(id),
        };
    }

    /// The services for the router, and the answers an hour of all rooms.
    pub fn services(&self) -> (Vec<Service>, u32) {
        let kept = self.lock();
        let services = kept
            .list
            .iter()
            .map(|p| Service {
                id: p.id.clone(),
                models: p.models.clone(),
                per_minute: p.rpm,
                per_hour: p.rph,
            })
            .collect();
        (services, kept.answers_per_hour)
    }

    /// The address and the key of a provider, for the request itself and nothing else.
    pub fn line(&self, id: &str) -> Option<(String, String)> {
        // The lock is held while the key is read, so an address never meets the key of another.
        let kept = self.lock();
        let provider = kept.list.iter().find(|p| p.id == id)?;
        // The Credential Manager may fail for a moment when others use it: a failed read is tried
        // again; a key that is not there is not.
        let target = self.target(id);
        let key = (0..3).find_map(|n| match credential::read(&target) {
            Ok(key) => Some(key),
            Err(_) => {
                if n < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                None
            }
        })??;
        Some((provider.base_url.clone(), key))
    }

    /// The owner changed or removed a provider: its pauses and its hint are over.
    fn renewed(&self, id: &str) {
        self.router().renew(id);
        self.trouble(id, None);
    }

    /// Where the key of `id` is kept in the Credential Manager.
    fn target(&self, id: &str) -> String {
        if self.tag.is_empty() {
            format!("MCP Terminal/provider/{id}")
        } else {
            format!("MCP Terminal/provider/{}/{id}", self.tag)
        }
    }

    fn save(&self, kept: &Kept) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let rows: Vec<Value> = kept
            .list
            .iter()
            .map(|p| {
                json!({ "id": p.id, "base_url": p.base_url, "models": show_models(&p.models),
                        "rpm": p.rpm, "rph": p.rph })
            })
            .collect();
        let text = serde_json::to_string_pretty(
            &json!({ "providers": rows, "answers_per_hour": kept.answers_per_hour }),
        )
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
        let mut row = json!({ "id": p.id, "base_url": p.base_url, "models": show_models(&p.models),
                "rpm": p.rpm, "rph": p.rph, "has_key": has_key });
        if let Some(hint) = self.troubles().get(&p.id) {
            row["trouble"] = json!(hint);
        }
        row
    }

    /// What an agent may see: the identifiers and the models, never an address or a key.
    pub fn for_agents(&self) -> String {
        let rows: Vec<Value> = self
            .lock()
            .list
            .iter()
            .map(|p| {
                let names: Vec<&str> = p.models.iter().map(|m| m.name.as_str()).collect();
                json!({ "id": p.id, "models": names })
            })
            .collect();
        json!({ "providers": rows }).to_string()
    }

    /// One command of the owner from the shell, answered as `provider:result`.
    pub fn command(&self, frame: &Value) -> Value {
        let mut answer = match frame["type"].as_str() {
            Some("provider:set") => self.set(frame),
            Some("provider:remove") => self.remove(frame),
            Some("provider:list") => {
                let kept = self.lock();
                let rows: Vec<Value> = kept.list.iter().map(|p| self.row(p)).collect();
                json!({ "ok": true, "providers": rows, "answers_per_hour": kept.answers_per_hour })
            }
            Some("provider:limits") => self.limits(frame),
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
        let models: Option<Vec<Model>> = match frame.get("models") {
            None | Some(Value::Null) => Some(Vec::new()),
            Some(Value::Array(rows)) if rows.len() <= MODELS_MOST => {
                rows.iter().map(read_model).collect()
            }
            _ => None,
        };
        let once = |models: &Vec<Model>| {
            (1..models.len()).all(|i| models[..i].iter().all(|m| m.name != models[i].name))
        };
        let Some(models) = models.filter(once) else {
            return fail(
                "INVALID",
                "The models are up to 32 different names without spaces; kinds are quick, review, writing and tools is true or false",
            );
        };
        let (Some(rpm), Some(rph)) = (read_limit(&frame["rpm"]), read_limit(&frame["rph"])) else {
            return fail("INVALID", "A limit is a whole number, 0 for no limit");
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
        let mut kept = self.lock();
        let known = kept.list.iter().position(|p| p.id == id);
        if known.is_none() && key.is_none() {
            return fail("INVALID", "A new provider needs a key");
        }
        if known.is_none() && kept.list.len() >= MOST {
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
            rpm,
            rph,
        };
        let before = kept.clone();
        match known {
            Some(at) => kept.list[at] = provider.clone(),
            None => kept.list.push(provider.clone()),
        }
        if self.save(&kept).is_err() {
            *kept = before;
            if known.is_none() {
                let _ = credential::delete(&self.target(id));
            }
            return fail("SAVE_FAILED", "The list of providers was not saved");
        }
        self.renewed(id);
        json!({ "ok": true, "provider": self.row(&provider) })
    }

    /// FR-15: the answers an hour of all rooms together.
    fn limits(&self, frame: &Value) -> Value {
        let given = &frame["answers_per_hour"];
        let Some(limit) = read_limit(given).filter(|_| !given.is_null()) else {
            return fail("INVALID", "A limit is a whole number, 0 for no limit");
        };
        let mut kept = self.lock();
        let before = std::mem::replace(&mut kept.answers_per_hour, limit);
        if self.save(&kept).is_err() {
            kept.answers_per_hour = before;
            return fail("SAVE_FAILED", "The limit was not saved");
        }
        json!({ "ok": true, "answers_per_hour": limit })
    }

    fn remove(&self, frame: &Value) -> Value {
        let id = frame["id"].as_str().unwrap_or("");
        let mut kept = self.lock();
        let Some(at) = kept.list.iter().position(|p| p.id == id) else {
            return fail("NOT_FOUND", "No such provider");
        };
        if credential::delete(&self.target(id)).is_err() {
            return fail(
                "KEYS_FAILED",
                "The Credential Manager did not forget the key",
            );
        }
        let before = kept.clone();
        kept.list.remove(at);
        if self.save(&kept).is_err() {
            *kept = before;
            return fail("SAVE_FAILED", "The list of providers was not saved");
        }
        self.renewed(id);
        json!({ "ok": true })
    }
}

fn load(file: &Path) -> Kept {
    let Ok(bytes) = fs::read(file) else {
        return Kept::default();
    };
    let whole = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
    let Some(rows) = whole["providers"].as_array() else {
        let _ = fs::rename(file, file.with_extension("json.bad"));
        return Kept::default();
    };
    let list = rows
        .iter()
        .filter_map(|row| {
            let id = row["id"].as_str().filter(|id| valid_id(id))?;
            let base_url = row["base_url"].as_str().filter(|u| valid_url(u))?;
            let models = row["models"]
                .as_array()?
                .iter()
                .filter_map(read_model)
                .collect();
            Some(Provider {
                id: id.to_owned(),
                base_url: base_url.to_owned(),
                models,
                rpm: read_limit(&row["rpm"]).unwrap_or(0),
                rph: read_limit(&row["rph"]).unwrap_or(0),
            })
        })
        .take(MOST)
        .collect();
    Kept {
        list,
        answers_per_hour: read_limit(&whole["answers_per_hour"]).unwrap_or(0),
    }
}
