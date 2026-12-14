//! SPEC-014: what the tools that change files changed, kept so that the owner can put it back.
//! Before a change every path it touches is looked at and copied; after it, what is there is
//! fingerprinted. A change is put back only while the paths are still as it left them.

use super::{Files, audit::Noted, error::Refusal};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const KEEP_MS: u64 = 30 * 86_400_000;
/// FR-4: copies of one operation and of the whole history.
const OPERATION_MOST: u64 = 64 << 20;
const STORE_MOST: u64 = 512 << 20;
const REPARSE_POINT: u32 = 0x400;
const META: &str = "meta.json";
/// SPEC-014, second slice: a checkpoint of a command covers at most this many entries, read in 2 s
/// before and 5 s after.
const CHECK_ENTRIES: usize = 10_000;
const CHECK_SCAN: Duration = Duration::from_secs(2);
const CHECK_RESCAN: Duration = Duration::from_secs(5);
/// What is kept of the files as they were after a change, for the line diff.
const AFTER_FILE_MOST: u64 = 1 << 20;
const AFTER_MOST: u64 = 8 << 20;
/// Paths of one operation whose diff one `history:diff` answers.
const DIFF_PATHS: usize = 8;

thread_local! {
    static SESSION: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Runs `work` as a call of session `id`: what it changes is recorded under that session.
pub fn in_session<T>(id: &str, work: impl FnOnce() -> T) -> T {
    SESSION.with(|s| id.clone_into(&mut s.borrow_mut()));
    let out = work();
    SESSION.with(|s| s.borrow_mut().clear());
    out
}

fn session() -> String {
    SESSION.with(|s| s.borrow().clone())
}

fn now_ms() -> u64 {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MCP_HISTORY_NOW_MS")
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

fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn fresh_id() -> String {
    let mut tail = [0u8; 4];
    let _ = getrandom::fill(&mut tail);
    format!("{:013}-{}", now_ms(), hex(&tail))
}

/// Where the history lives: `%LOCALAPPDATA%\MCP Terminal Data\history` (FR-3).
pub fn default_dir() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("MCP_HISTORY_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let base = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty())?;
    Some(Path::new(&base).join("MCP Terminal Data").join("history"))
}

/// Copies of one operation, as they are made.
struct Copier {
    dir: PathBuf,
    count: usize,
    bytes: u64,
}

impl Copier {
    fn keep(&mut self, data: &[u8]) -> io::Result<String> {
        self.bytes += data.len() as u64;
        if self.bytes > OPERATION_MOST {
            return Err(io::Error::other("too large"));
        }
        let name = format!("b{}", self.count);
        self.count += 1;
        fs::write(self.dir.join(&name), data)?;
        Ok(name)
    }
}

/// What is at `path`: nothing, a file or a folder with what is in it, with a fingerprint. With a
/// copier the bytes are kept too. A link or a junction is not followed and cannot be kept.
fn look(path: &Path, mut copier: Option<&mut Copier>) -> io::Result<Value> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(json!({ "kind": "none" })),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_symlink() || meta.file_attributes() & REPARSE_POINT != 0 {
        return Err(io::Error::other("a link"));
    }
    if meta.is_file() {
        let data = fs::read(path)?;
        let mut state = json!({ "kind": "file", "size": data.len(), "sha": sha(&data) });
        if let Some(copier) = copier {
            state["blob"] = json!(copier.keep(&data)?);
        }
        return Ok(state);
    }
    // A folder: every entry under it, in name order, folders before what is in them.
    let mut entries = Vec::new();
    let mut size = 0u64;
    let mut waiting = vec![(path.to_path_buf(), String::new())];
    while let Some((dir, rel)) = waiting.pop() {
        let mut names: Vec<_> = fs::read_dir(&dir)?
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            let full = dir.join(&name);
            let inner = if rel.is_empty() {
                name
            } else {
                format!("{rel}\\{name}")
            };
            let meta = fs::symlink_metadata(&full)?;
            if meta.file_type().is_symlink() || meta.file_attributes() & REPARSE_POINT != 0 {
                return Err(io::Error::other("a link"));
            }
            if meta.is_dir() {
                entries.push(json!({ "rel": inner, "kind": "dir" }));
                waiting.push((full, inner));
            } else {
                let data = fs::read(&full)?;
                size += data.len() as u64;
                let mut entry = json!({ "rel": inner, "kind": "file", "sha": sha(&data) });
                if let Some(copier) = copier.as_deref_mut() {
                    entry["blob"] = json!(copier.keep(&data)?);
                }
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|a, b| a["rel"].as_str().cmp(&b["rel"].as_str()));
    let print: String = entries
        .iter()
        .map(|e| format!("{} {} {}\n", e["kind"], e["rel"], e["sha"]))
        .collect();
    let mut state = json!({ "kind": "dir", "size": size, "sha": sha(print.as_bytes()) });
    if copier.is_some() {
        state["entries"] = Value::Array(entries);
    }
    Ok(state)
}

/// Two states are the same when their kind and fingerprint are.
fn same(a: &Value, b: &Value) -> bool {
    a["kind"] == b["kind"] && a["sha"] == b["sha"]
}

/// The first path that is missing on the way down to `path`: a change that makes `path` makes the
/// folders above it too, and putting it back takes them away.
fn topmost_missing(path: &str) -> String {
    let mut top = Path::new(path);
    if fs::symlink_metadata(top).is_ok() {
        return path.to_owned();
    }
    while let Some(up) = top.parent() {
        if up.as_os_str().is_empty() || fs::symlink_metadata(up).is_ok() {
            break;
        }
        top = up;
    }
    top.to_string_lossy().into_owned()
}

fn clean(state: &Value) -> Value {
    json!({ "kind": state["kind"], "size": state["size"], "sha": state["sha"] })
}

pub struct History {
    dir: Option<PathBuf>,
    /// SPEC-014, second slice: commands are checkpointed (`CHECKPOINTS=on`).
    checkpoints: bool,
    used: AtomicU64,
    /// One rollback or one record of the store at a time.
    lock: Mutex<()>,
}

impl Default for History {
    fn default() -> Self {
        Self::off()
    }
}

/// One operation on its way: its copies wait in a folder of their own until it is done.
pub struct Record<'a> {
    history: &'a History,
    op: Option<Op>,
}

struct Op {
    id: String,
    tool: &'static str,
    session: String,
    time: u64,
    tmp: PathBuf,
    paths: Vec<(String, Value)>,
    bytes: u64,
}

impl Drop for Record<'_> {
    fn drop(&mut self) {
        if let Some(op) = self.op.take() {
            let _ = fs::remove_dir_all(&op.tmp);
        }
    }
}

impl Record<'_> {
    /// The change was made: what is there now is fingerprinted and the record kept.
    pub fn commit(mut self, files: &Files) {
        let Some(op) = self.op.take() else {
            return;
        };
        let mut after_bytes = 0u64;
        let paths: Vec<Value> = op
            .paths
            .iter()
            .enumerate()
            .map(|(n, (path, before))| {
                let mut after =
                    look(Path::new(path), None).unwrap_or_else(|_| json!({ "kind": "unknown" }));
                if let Some(tag) = keep_after(&op.tmp, n, path, &after, &mut after_bytes) {
                    after["blob"] = json!(tag);
                }
                json!({ "path": path, "before": before, "after": after })
            })
            .collect();
        let bytes = op.bytes + after_bytes;
        let meta = json!({
            "id": op.id, "session": op.session, "tool": op.tool, "time_ms": op.time,
            "paths": paths, "rolled_back": false, "barrier": false, "bytes": bytes,
        });
        let Some(dir) = &self.history.dir else {
            return;
        };
        let kept = fs::write(op.tmp.join(META), meta.to_string())
            .and_then(|()| fs::rename(&op.tmp, dir.join(&op.id)));
        if kept.is_ok() {
            self.history.used.fetch_add(bytes, Ordering::SeqCst);
            let noted = [("id", Noted::Text(&op.id)), ("tool", Noted::Text(op.tool))];
            files.audit("HISTORY_RECORD", &noted);
        } else {
            let _ = fs::remove_dir_all(&op.tmp);
        }
    }
}

impl History {
    pub fn off() -> Self {
        Self {
            dir: None,
            checkpoints: false,
            used: AtomicU64::new(0),
            lock: Mutex::new(()),
        }
    }
    /// The history in `dir`, made when it is missing; records older than 30 days go.
    pub fn open(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let history = Self {
            dir: Some(dir),
            checkpoints: false,
            used: AtomicU64::new(0),
            lock: Mutex::new(()),
        };
        history.sweep();
        // A checkpoint the last run did not finish stays a barrier.
        if let Some(dir) = &history.dir {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                if let Some(mut meta) = read_meta(&entry.path())
                    && meta["pending"] == true
                {
                    abandon(&entry.path(), &mut meta, "not_finished");
                }
            }
        }
        Ok(history)
    }
    pub fn with_checkpoints(mut self, on: bool) -> Self {
        self.checkpoints = on && self.dir.is_some();
        self
    }
    pub fn on(&self) -> bool {
        self.dir.is_some()
    }
    /// FR-5: records older than 30 days and unfinished ones go; the size of what stays is counted.
    pub fn sweep(&self) {
        let Some(dir) = &self.dir else {
            return;
        };
        let _turn = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let oldest = now_ms().saturating_sub(KEEP_MS);
        let mut used = 0;
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let time: u64 = name
                .split('-')
                .next()
                .and_then(|t| t.parse().ok())
                .unwrap_or(0);
            if name.starts_with('.') || time < oldest {
                let _ = fs::remove_dir_all(entry.path());
                continue;
            }
            if let Some(meta) = read_meta(&entry.path()) {
                used += meta["bytes"].as_u64().unwrap_or(0);
            }
        }
        self.used.store(used, Ordering::SeqCst);
    }
    /// FR-2, FR-4: before a change of `paths`. Every path is looked at and copied; when that cannot
    /// be done or is over the limits, the change is refused and nothing is changed.
    pub fn begin(&self, tool: &'static str, paths: &[&str]) -> Result<Record<'_>, Refusal> {
        let Some(dir) = &self.dir else {
            return Ok(Record {
                history: self,
                op: None,
            });
        };
        let mut tracked: Vec<String> = Vec::new();
        for path in paths {
            let top = topmost_missing(path);
            if !tracked.iter().any(|t| t.eq_ignore_ascii_case(&top)) {
                tracked.push(top);
            }
        }
        let id = fresh_id();
        let tmp = dir.join(format!(".tmp-{id}"));
        let unrecorded =
            || Refusal::Fixed("History could not record this operation; nothing was changed");
        fs::create_dir_all(&tmp).map_err(|_| unrecorded())?;
        let mut record = Record {
            history: self,
            op: Some(Op {
                id,
                tool,
                session: session(),
                time: now_ms(),
                tmp: tmp.clone(),
                paths: Vec::new(),
                bytes: 0,
            }),
        };
        let mut copier = Copier {
            dir: tmp,
            count: 0,
            bytes: 0,
        };
        let mut states = Vec::new();
        for path in tracked {
            match look(Path::new(&path), Some(&mut copier)) {
                Ok(state) => states.push((path, state)),
                Err(e) if e.to_string() == "too large" => {
                    return Err(Refusal::Fixed(
                        "History keeps at most 64 MiB per operation; nothing was changed",
                    ));
                }
                Err(_) => return Err(unrecorded()),
            }
        }
        if self.used.load(Ordering::SeqCst) + copier.bytes > STORE_MOST {
            return Err(Refusal::Fixed(
                "History is full (512 MiB); nothing was changed",
            ));
        }
        if let Some(op) = record.op.as_mut() {
            op.paths = states;
            op.bytes = copier.bytes;
        }
        Ok(record)
    }
    /// FR-9: a command ran in `session`; the session as a whole cannot be put back past it.
    /// A barrier of `tool`; `reason` tells why no checkpoint was made.
    fn barrier_of(&self, tool: &str, reason: Option<&str>) {
        let Some(dir) = &self.dir else {
            return;
        };
        let id = fresh_id();
        let meta = json!({
            "id": id, "session": session(), "tool": tool, "time_ms": now_ms(),
            "paths": [], "rolled_back": false, "barrier": true, "bytes": 0, "reason": reason,
        });
        let place = dir.join(&id);
        if fs::create_dir_all(&place).is_ok() {
            let _ = fs::write(place.join(META), meta.to_string());
        }
    }
    /// Every record, newest first; copies and their names are not told (FR-10).
    fn records(&self) -> Vec<Value> {
        let Some(dir) = &self.dir else {
            return Vec::new();
        };
        let mut all: Vec<Value> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .filter_map(|e| read_meta(&e.path()))
            .collect();
        all.sort_by(|a, b| b["id"].as_str().cmp(&a["id"].as_str()));
        all
    }
    fn public(meta: &Value) -> Value {
        let paths: Vec<Value> = meta["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| json!({ "path": p["path"], "before": clean(&p["before"]), "after": clean(&p["after"]) }))
            .collect();
        json!({
            "id": meta["id"], "session": meta["session"], "tool": meta["tool"],
            "time_ms": meta["time_ms"], "rolled_back": meta["rolled_back"],
            "barrier": meta["barrier"], "paths": paths,
            "checkpoint": meta["checkpoint"] == true, "pending": meta["pending"] == true,
            "reason": meta["reason"], "root": meta["root"],
        })
    }
}

fn read_meta(place: &Path) -> Option<Value> {
    let text = fs::read_to_string(place.join(META)).ok()?;
    serde_json::from_str(&text).ok()
}

impl Files {
    pub fn history(&self) -> &History {
        &self.history
    }
    /// FR-10: one command of the shell, answered as `history:result`.
    pub fn history_command(&self, frame: &Value) -> Value {
        let request = frame["request_id"].clone();
        let mut answer = if !self.history.on() {
            json!({ "ok": false, "error": "OFF", "message": "History is off (HISTORY=off)" })
        } else {
            match frame["type"].as_str() {
                Some("history:list") => {
                    let limit = frame["limit"].as_u64().unwrap_or(200) as usize;
                    let wanted = frame["session"].as_str();
                    let items: Vec<Value> = self
                        .history
                        .records()
                        .iter()
                        .filter(|m| wanted.is_none_or(|s| m["session"] == s))
                        .take(limit)
                        .map(History::public)
                        .collect();
                    json!({ "ok": true, "items": items })
                }
                Some("history:rollback") => match frame["id"].as_str() {
                    Some(id) => self.roll_back(Some(id), None),
                    None => json!({ "ok": false, "error": "INVALID", "message": "id is required" }),
                },
                Some("history:diff") => match frame["id"].as_str() {
                    Some(id) => self.history_diff(id, frame["path"].as_str()),
                    None => json!({ "ok": false, "error": "INVALID", "message": "id is required" }),
                },
                Some("history:rollback_session") => match frame["session"].as_str() {
                    Some(session) => self.roll_back(None, Some(session)),
                    None => {
                        json!({ "ok": false, "error": "INVALID", "message": "session is required" })
                    }
                },
                _ => {
                    json!({ "ok": false, "error": "INVALID", "message": "Unknown history command" })
                }
            }
        };
        answer["type"] = json!("history:result");
        answer["request_id"] = request;
        answer
    }
    /// FR-7..FR-9: one operation, or every operation of a session newest first. Everything is
    /// checked before anything is changed.
    fn roll_back(&self, id: Option<&str>, session: Option<&str>) -> Value {
        let _turn = self.history.lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(dir) = self.history.dir.clone() else {
            return json!({ "ok": false, "error": "OFF" });
        };
        let all = self.history.records();
        let chosen: Vec<&Value> = match (id, session) {
            (Some(id), _) => all.iter().filter(|m| m["id"] == id).collect(),
            (_, Some(s)) => all
                .iter()
                .filter(|m| m["session"] == s && m["rolled_back"] != true)
                .collect(),
            _ => Vec::new(),
        };
        let Some(first) = chosen.first() else {
            return json!({ "ok": false, "error": "MISSING", "message": "No such operation in the history" });
        };
        if id.is_some() && first["rolled_back"] == true {
            return json!({ "ok": false, "error": "ALREADY", "message": "This operation was already rolled back" });
        }
        if chosen.iter().any(|m| m["pending"] == true) {
            return json!({ "ok": false, "error": "RUNNING", "message": "A command of this checkpoint is still running" });
        }
        if session.is_some() && chosen.iter().any(|m| m["barrier"] == true) {
            return json!({ "ok": false, "error": "BARRIER", "message": "terminal_execute ran in this session; roll back single operations instead" });
        }
        // What each path must be now, operation by operation from the newest one.
        let mut expected: HashMap<String, Value> = HashMap::new();
        let mut paths: Vec<String> = Vec::new();
        let every: Vec<String> = chosen
            .iter()
            .flat_map(|m| m["paths"].as_array().cloned().unwrap_or_default())
            .filter_map(|p| p["path"].as_str().map(str::to_lowercase))
            .collect();
        let nested = |key: &str| {
            every.iter().any(|other| {
                other != key
                    && (other.starts_with(&format!("{key}\\"))
                        || key.starts_with(&format!("{other}\\")))
            })
        };
        for meta in &chosen {
            for p in meta["paths"].as_array().into_iter().flatten() {
                let path = p["path"].as_str().unwrap_or_default().to_owned();
                let key = path.to_lowercase();
                if let Err(refusal) = self.place(&path, &self.home, "history_rollback", true) {
                    return json!({ "ok": false, "error": "REFUSED", "path": path, "message": refusal.to_string() });
                }
                paths.push(path.clone());
                if nested(&key) {
                    continue;
                }
                let now = match expected.get(&key) {
                    Some(state) => state.clone(),
                    None => match look(Path::new(&path), None) {
                        Ok(state) => state,
                        Err(_) => json!({ "kind": "unknown" }),
                    },
                };
                if !same(&now, &p["after"]) {
                    return json!({ "ok": false, "error": "CONFLICT", "path": path, "message": format!("{path} was changed after the operation; nothing was rolled back") });
                }
                expected.insert(key, p["before"].clone());
            }
        }
        let named: Vec<&str> = paths.iter().map(String::as_str).collect();
        let _wait = self.queues.wait(&named, &self.home);
        let mut done = Vec::new();
        for meta in &chosen {
            let place = dir.join(meta["id"].as_str().unwrap_or_default());
            // Checked again right before: a path inside another one could not be checked ahead.
            for p in meta["paths"].as_array().into_iter().flatten() {
                let path = p["path"].as_str().unwrap_or_default();
                let now =
                    look(Path::new(path), None).unwrap_or_else(|_| json!({ "kind": "unknown" }));
                if !same(&now, &p["after"]) {
                    return json!({ "ok": false, "error": "CONFLICT", "path": path, "done": done, "message": format!("{path} was changed after the operation; rollback stopped") });
                }
            }
            if let Err(e) = put_back(&place, meta) {
                return json!({ "ok": false, "error": "FAILED", "done": done, "message": format!("Rollback stopped: {e}") });
            }
            let mut marked = (*meta).clone();
            marked["rolled_back"] = json!(true);
            let _ = fs::write(place.join(META), marked.to_string());
            let id = meta["id"].as_str().unwrap_or_default();
            self.audit("HISTORY_ROLLBACK", &[("id", Noted::Text(id))]);
            done.push(json!(id));
        }
        json!({ "ok": true, "done": done })
    }
}

/// One operation put back: what it left goes, what was there before comes back.
fn put_back(place: &Path, meta: &Value) -> io::Result<()> {
    let paths: Vec<&Value> = meta["paths"].as_array().into_iter().flatten().collect();
    for p in paths.iter().rev() {
        let path = Path::new(p["path"].as_str().unwrap_or_default());
        match p["after"]["kind"].as_str() {
            Some("file") => fs::remove_file(path)?,
            Some("dir") => fs::remove_dir_all(path)?,
            _ => {}
        }
    }
    for p in &paths {
        let path = Path::new(p["path"].as_str().unwrap_or_default());
        let before = &p["before"];
        match before["kind"].as_str() {
            Some("file") => {
                let blob = before["blob"].as_str().unwrap_or_default();
                // A file a command deleted with its folder comes back with the folder.
                if let Some(up) = path.parent() {
                    fs::create_dir_all(up)?;
                }
                fs::write(path, fs::read(place.join(blob))?)?;
            }
            Some("dir") => {
                fs::create_dir_all(path)?;
                for entry in before["entries"].as_array().into_iter().flatten() {
                    let inner = path.join(entry["rel"].as_str().unwrap_or_default());
                    if entry["kind"] == "dir" {
                        fs::create_dir_all(&inner)?;
                    } else {
                        let blob = entry["blob"].as_str().unwrap_or_default();
                        if let Some(up) = inner.parent() {
                            fs::create_dir_all(up)?;
                        }
                        fs::write(&inner, fs::read(place.join(blob))?)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// SPEC-014, second slice: the file as it is after a change, kept for the line diff when it is small
/// (1 MiB a file, 8 MiB an operation). The name of the copy, or `None`.
fn keep_after(place: &Path, n: usize, path: &str, after: &Value, used: &mut u64) -> Option<String> {
    let size = after["size"].as_u64()?;
    if after["kind"] != "file" || size > AFTER_FILE_MOST || *used + size > AFTER_MOST {
        return None;
    }
    let data = fs::read(path).ok()?;
    if after["sha"] != sha(&data) {
        return None;
    }
    let tag = format!("a{n}");
    fs::write(place.join(&tag), &data).ok()?;
    *used += size;
    Some(tag)
}

/// One entry of a checkpointed folder.
struct Seen {
    rel: String,
    dir: bool,
    size: u64,
    sha: String,
    blob: Option<String>,
}

/// Every entry under `root` but `.git` and server configuration, copied with a copier. A link, a
/// junction, more than 10 000 entries, too long or a file that cannot be read: no checkpoint.
fn scan(
    root: &Path,
    files: &Files,
    mut copier: Option<&mut Copier>,
    deadline: Instant,
) -> Result<Vec<Seen>, &'static str> {
    let mut seen = Vec::new();
    let mut waiting = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = waiting.pop() {
        let names: Vec<String> = fs::read_dir(&dir)
            .map_err(|_| "unreadable")?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<_>>()
            .map_err(|_| "unreadable")?;
        for name in names {
            if Instant::now() > deadline {
                return Err("too_slow");
            }
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let full = dir.join(&name);
            if files.blocked(&full.to_string_lossy(), None) {
                continue;
            }
            let inner = if rel.is_empty() {
                name
            } else {
                format!("{rel}\\{name}")
            };
            let meta = fs::symlink_metadata(&full).map_err(|_| "unreadable")?;
            if meta.file_type().is_symlink() || meta.file_attributes() & REPARSE_POINT != 0 {
                return Err("link");
            }
            if seen.len() >= CHECK_ENTRIES {
                return Err("too_many");
            }
            if meta.is_dir() {
                seen.push(Seen {
                    rel: inner.clone(),
                    dir: true,
                    size: 0,
                    sha: String::new(),
                    blob: None,
                });
                waiting.push((full, inner));
            } else {
                let data = fs::read(&full).map_err(|_| "unreadable")?;
                let blob = match copier.as_deref_mut() {
                    Some(copier) => Some(copier.keep(&data).map_err(|e| {
                        if e.to_string() == "too large" {
                            "too_large"
                        } else {
                            "unrecorded"
                        }
                    })?),
                    None => None,
                };
                seen.push(Seen {
                    rel: inner,
                    dir: false,
                    size: data.len() as u64,
                    sha: sha(&data),
                    blob,
                });
            }
        }
    }
    Ok(seen)
}

/// A checkpoint that cannot be finished: its copies go, the record stays as a barrier.
fn abandon(place: &Path, meta: &mut Value, reason: &str) {
    for entry in fs::read_dir(place).into_iter().flatten().flatten() {
        if entry.file_name() != META {
            let _ = fs::remove_file(entry.path());
        }
    }
    meta["pending"] = json!(false);
    meta["barrier"] = json!(true);
    meta["reason"] = json!(reason);
    meta["bytes"] = json!(0);
    let _ = fs::write(place.join(META), meta.to_string());
}

/// SPEC-014, second slice: the folder of a command as it was before it, until the command ends.
/// While it waits, its record is a barrier that cannot be rolled back.
pub struct Checkpoint {
    place: PathBuf,
    meta: Value,
    root: String,
    before: Vec<Seen>,
    bytes: u64,
    done: bool,
}

impl Drop for Checkpoint {
    fn drop(&mut self) {
        if !self.done {
            abandon(&self.place, &mut self.meta, "not_finished");
        }
    }
}

impl Checkpoint {
    /// The command ended; `ok` when it ended by itself (not by a timeout, a cancel or a stop of the
    /// server). What changed is recorded as paths, as for the file tools; the rest of the copies go.
    pub fn finish(mut self, files: &Files, ok: bool) {
        self.done = true;
        let history = files.history();
        let release = |bytes: u64| {
            let _ = history
                .used
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |u| {
                    Some(u.saturating_sub(bytes))
                });
        };
        let after = if ok {
            scan(
                Path::new(&self.root),
                files,
                None,
                Instant::now() + CHECK_RESCAN,
            )
        } else {
            Err("not_finished")
        };
        let after = match after {
            Ok(after) => after,
            Err(reason) => {
                release(self.bytes);
                abandon(&self.place, &mut self.meta, reason);
                return;
            }
        };
        let was: HashMap<String, &Seen> = self
            .before
            .iter()
            .map(|s| (s.rel.to_lowercase(), s))
            .collect();
        let now: HashMap<String, &Seen> = after.iter().map(|s| (s.rel.to_lowercase(), s)).collect();
        let mut names: Vec<&String> = was.keys().chain(now.keys()).collect();
        names.sort();
        names.dedup();
        let root = Path::new(&self.root);
        let (mut paths, mut kept, mut after_bytes) = (Vec::new(), HashSet::new(), 0u64);
        for name in names {
            let (b, a) = (was.get(name).copied(), now.get(name).copied());
            let changed = match (b, a) {
                (Some(b), Some(a)) => b.dir != a.dir || (!b.dir && b.sha != a.sha),
                (None, None) => false,
                _ => true,
            };
            let Some(rel) = a.or(b).map(|s| s.rel.clone()).filter(|_| changed) else {
                continue;
            };
            let full = root.join(&rel);
            let path = full.to_string_lossy().into_owned();
            let before = match b {
                None => json!({ "kind": "none" }),
                Some(b) if b.dir => json!({ "kind": "dir", "size": 0, "sha": null, "entries": [] }),
                Some(b) => {
                    if let Some(blob) = &b.blob {
                        kept.insert(blob.clone());
                    }
                    json!({ "kind": "file", "size": b.size, "sha": b.sha, "blob": b.blob })
                }
            };
            let mut after = match a {
                None => json!({ "kind": "none" }),
                Some(a) if a.dir => {
                    look(&full, None).unwrap_or_else(|_| json!({ "kind": "unknown" }))
                }
                Some(a) => json!({ "kind": "file", "size": a.size, "sha": a.sha }),
            };
            if let Some(tag) = keep_after(&self.place, paths.len(), &path, &after, &mut after_bytes)
            {
                after["blob"] = json!(tag);
            }
            paths.push(json!({ "path": path, "before": before, "after": after }));
        }
        let mut bytes = after_bytes;
        for seen in &self.before {
            if let Some(blob) = &seen.blob {
                if kept.contains(blob) {
                    bytes += seen.size;
                } else {
                    let _ = fs::remove_file(self.place.join(blob));
                }
            }
        }
        self.meta["paths"] = json!(paths);
        self.meta["pending"] = json!(false);
        self.meta["barrier"] = json!(false);
        self.meta["bytes"] = json!(bytes);
        let _ = fs::write(self.place.join(META), self.meta.to_string());
        release(self.bytes);
        history.used.fetch_add(bytes, Ordering::SeqCst);
        let id = self.meta["id"].as_str().unwrap_or_default();
        let tool = self.meta["tool"].as_str().unwrap_or_default();
        files.audit(
            "HISTORY_RECORD",
            &[("id", Noted::Text(id)), ("tool", Noted::Text(tool))],
        );
    }
}

impl Files {
    /// SPEC-014, second slice: before a command of `tool` in `root`. `None` when there is no
    /// checkpoint: then, while the history is on, the command is a barrier as in the first slice.
    pub fn checkpoint(&self, tool: &'static str, root: &str) -> Option<Checkpoint> {
        let history = &self.history;
        let dir = history.dir.clone()?;
        if !history.checkpoints {
            history.barrier_of(tool, None);
            return None;
        }
        let id = fresh_id();
        let place = dir.join(&id);
        let mut meta = json!({
            "id": id, "session": session(), "tool": tool, "time_ms": now_ms(),
            "paths": [], "rolled_back": false, "barrier": true, "pending": true,
            "checkpoint": true, "root": root, "bytes": 0,
        });
        if fs::create_dir_all(&place)
            .and_then(|()| fs::write(place.join(META), meta.to_string()))
            .is_err()
        {
            let _ = fs::remove_dir_all(&place);
            history.barrier_of(tool, Some("unrecorded"));
            return None;
        }
        let mut copier = Copier {
            dir: place.clone(),
            count: 0,
            bytes: 0,
        };
        let scanned = scan(
            Path::new(root),
            self,
            Some(&mut copier),
            Instant::now() + CHECK_SCAN,
        );
        let scanned = scanned.and_then(|seen| {
            if history.used.load(Ordering::SeqCst) + copier.bytes > STORE_MOST {
                Err("store_full")
            } else {
                Ok(seen)
            }
        });
        match scanned {
            Ok(before) => {
                meta["bytes"] = json!(copier.bytes);
                let _ = fs::write(place.join(META), meta.to_string());
                history.used.fetch_add(copier.bytes, Ordering::SeqCst);
                Some(Checkpoint {
                    place,
                    meta,
                    root: root.to_owned(),
                    before,
                    bytes: copier.bytes,
                    done: false,
                })
            }
            Err(reason) => {
                abandon(&place, &mut meta, reason);
                None
            }
        }
    }
    /// SPEC-014, second slice: the line diff of the paths of one operation, from the copies of the
    /// history. Masked, bounded, only for the shell and never in the audit.
    fn history_diff(&self, id: &str, only: Option<&str>) -> Value {
        let Some(dir) = self.history.dir.clone() else {
            return json!({ "ok": false, "error": "OFF" });
        };
        let Some(meta) = self.history.records().into_iter().find(|m| m["id"] == id) else {
            return json!({ "ok": false, "error": "MISSING", "message": "No such operation in the history" });
        };
        let place = dir.join(id);
        let read = |state: &Value| -> Option<Vec<u8>> {
            match state["kind"].as_str() {
                Some("none") => Some(Vec::new()),
                Some("file") => {
                    let blob = state["blob"].as_str()?;
                    if blob.contains(['\\', '/', '.']) {
                        return None;
                    }
                    fs::read(place.join(blob)).ok()
                }
                _ => None,
            }
        };
        let mask = |text: &str| self.workspace().mask(text);
        let (mut items, mut more) = (Vec::new(), false);
        for p in meta["paths"].as_array().into_iter().flatten() {
            let path = p["path"].as_str().unwrap_or_default();
            if only.is_some_and(|o| !o.eq_ignore_ascii_case(path)) {
                continue;
            }
            if items.len() >= DIFF_PATHS {
                more = true;
                break;
            }
            let diff = match (read(&p["before"]), read(&p["after"])) {
                (Some(old), Some(new)) => crate::preview::unified(&old, &new, mask),
                _ => json!({
                    "unavailable": "not_kept",
                    "before_bytes": p["before"]["size"],
                    "after_bytes": p["after"]["size"],
                }),
            };
            items.push(json!({ "path": path, "diff": diff }));
        }
        json!({ "ok": true, "id": id, "diffs": items, "more": more })
    }
}
