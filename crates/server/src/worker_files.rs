//! SPEC-022 FR-7, FR-10 (task 7, first part): the file tools a worker calls. It reads and lists only
//! inside its folder; with `write` or `full` it also writes, through the file layer, so every write
//! has a record in the history (SPEC-014) under the label of the worker, and a path booked by another
//! member is refused before any change. Delete, move and the rest are not tools of a worker at all.
//! What a file says is data: nothing here runs it.
#![allow(dead_code)] // the loop of the worker (the next part of task 7) is the user of this module
use crate::files::{Files, history};
use mcp_terminal_core::{grant::Access, json::Json, paths};
use serde_json::{Value, json};
use std::{fmt::Display, fs, sync::Arc};

pub const READ: &str = "read_file";
pub const LIST: &str = "list_files";
pub const WRITE: &str = "write_file";
/// The most a worker lists at once.
const LIST_MOST: u64 = 200;

/// Whether a booking of another member holds any of these paths.
pub type Blocked = Box<dyn Fn(&[String]) -> bool + Send + Sync>;

pub struct WorkerFiles {
    files: Arc<Files>,
    folder: String,
    access: Access,
    label: String,
    blocked: Blocked,
}

impl WorkerFiles {
    pub fn new(
        files: Arc<Files>,
        folder: &str,
        access: Access,
        room: u64,
        worker: u64,
        blocked: Blocked,
    ) -> Self {
        Self {
            files,
            folder: folder.to_owned(),
            access,
            label: format!("worker:{room}:{worker}"),
            blocked,
        }
    }

    /// The name under which the history keeps what this worker changes (FR-7).
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The tools the provider is told about: only those the level of access allows.
    pub fn tools(&self) -> Vec<Value> {
        let tool = |name: &str, about: &str, properties: Value, required: &[&str]| {
            json!({ "type": "function", "function": {
                "name": name, "description": about,
                "parameters": { "type": "object", "properties": properties, "required": required }
            } })
        };
        let mut tools = vec![
            tool(
                READ,
                "Reads a file inside your folder.",
                json!({ "path": { "type": "string" }, "offset": { "type": "integer" }, "length": { "type": "integer" } }),
                &["path"],
            ),
            tool(
                LIST,
                "Lists a folder inside your folder.",
                json!({ "path": { "type": "string" }, "recursive": { "type": "boolean" } }),
                &[],
            ),
        ];
        if self.access.writes() {
            tools.push(tool(
                WRITE,
                "Writes a whole file inside your folder.",
                json!({ "path": { "type": "string" }, "content": { "type": "string" } }),
                &["path", "content"],
            ));
        }
        tools
    }

    /// One call of the model. `Err` is the text the model gets back: a code and a few words.
    pub fn call(&self, name: &str, args: &Value) -> Result<String, String> {
        match name {
            READ => {
                let target = self.inside(args["path"].as_str().unwrap_or_default())?;
                let offset = args["offset"].as_u64().unwrap_or(0);
                let length = args["length"].as_u64();
                show(
                    self.files
                        .read(&target, &self.folder, false, offset, length),
                )
            }
            LIST => {
                let target = self.inside(args["path"].as_str().unwrap_or("."))?;
                let recursive = args["recursive"].as_bool().unwrap_or(false);
                show(
                    self.files
                        .list(&target, &self.folder, recursive, LIST_MOST, 0),
                )
            }
            WRITE => {
                if !self.access.writes() {
                    return Err("READ_ONLY: this worker may not change files".to_owned());
                }
                let Some(content) = args["content"].as_str() else {
                    return Err("INVALID: content is required".to_owned());
                };
                let target = self.inside(args["path"].as_str().unwrap_or_default())?;
                if (self.blocked)(std::slice::from_ref(&target)) {
                    return Err(
                        "FILE_LEASED: this path is not available for writing now".to_owned()
                    );
                }
                history::in_session(&self.label, || {
                    show(
                        self.files
                            .write(&target, &self.folder, content, false, false, None),
                    )
                })
            }
            _ => Err(format!("UNKNOWN_TOOL: {name} is not a tool of this worker")),
        }
    }

    /// The absolute path of `raw`, if it is inside the folder of the worker by name and by where it
    /// really is: a link inside the folder that leads out is refused.
    fn inside(&self, raw: &str) -> Result<String, String> {
        confine(&self.folder, raw)
    }
}

/// The absolute path of the given path when it is inside the folder by name and by where it is.
pub(crate) fn confine(folder: &str, raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("INVALID: path is required".to_owned());
    }
    let outside = || Err("OUTSIDE_FOLDER: a worker works only inside its folder".to_owned());
    let target = paths::resolve(&[raw], folder);
    if !paths::is_inside(folder, &target, folder) {
        return outside();
    }
    let Some(root) = real(folder) else {
        return Err("NOT_FOUND: the folder of the worker is not there".to_owned());
    };
    // The nearest part that exists is judged by where it is, not by its name.
    let mut probe = target.clone();
    loop {
        if let Some(at) = real(&probe) {
            if !paths::is_inside(&root, &at, &root) {
                return outside();
            }
            break;
        }
        match paths::parent(&probe) {
            Some(up) if up != probe => probe = up.to_owned(),
            _ => break,
        }
    }
    Ok(target)
}

/// Where a path really is, without the prefix Windows adds to long names.
pub(crate) fn real(path: &str) -> Option<String> {
    let real = fs::canonicalize(path).ok()?;
    let text = real.to_string_lossy();
    Some(text.trim_start_matches(r"\\?\").to_owned())
}

fn show<E: Display>(result: Result<Json, E>) -> Result<String, String> {
    result
        .map(|json| json.pretty(&|text| text.to_owned()))
        .map_err(|refusal| refusal.to_string())
}

#[cfg(test)]
#[path = "worker_files_tests.rs"]
mod tests;
