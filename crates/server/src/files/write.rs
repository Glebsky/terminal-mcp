//! The tools that change files. A path is judged by its name first, as for the read-only tools
//! (`place`). What changes is then reached through an open folder whose place was asked of its
//! handle: a name is made under that folder and not under a path, so a folder that is swapped for a
//! link after it was judged gets nothing. This is stricter than the reference, which works by name.
use super::{
    Files,
    audit::Noted,
    error::{EEXIST, ENOTDIR, Refusal, absent, failure, node},
    held::{Held, Want, held, hold, is_folder},
};
use mcp_terminal_core::{FILE_MKDIR, json::Json, paths};
use mcp_terminal_handles::{self as handles, Existing, Kind, Request};
use std::{ffi::OsStr, io};

// Rights, sharing and errors as Windows counts them.
const LIST_DIRECTORY: u32 = 0x0001;
const SHARE_ALL: u32 = 7;
const ACCESS_DENIED: i32 = 5;
const NAME_TAKEN: i32 = 183;

impl Files {
    /// `file_mkdir`: the folder, with every folder that is missing above it.
    pub fn mkdir(&self, input: &str, cwd: &str) -> Result<Json, Refusal> {
        let (target, _) = self.place(input, cwd, FILE_MKDIR, false)?;
        self.mkdir_at(input, target)
    }
    /// What `mkdir` answers about `target`, the path `place` let through for `input`.
    pub(super) fn mkdir_at(&self, input: &str, target: String) -> Result<Json, Refusal> {
        self.folder(input, &target, FILE_MKDIR, true)?;
        self.audit(FILE_MKDIR, &[("path", Noted::Text(&target))]);
        // As the reference answers, also for a folder that was there.
        Ok(Json::Map(vec![
            ("path", Json::Str(target)),
            ("created", Json::Bool(true)),
        ]))
    }
    /// The folder `dir`, open, made together with every folder that is missing above it (`mkdir`
    /// with `recursive` of the reference). Each level is opened and judged by where its handle is,
    /// and the next one is made under that handle. `last`: `dir` is the folder that was asked for and
    /// not one above it, which decides what the reference says when something else has the name.
    fn folder(&self, input: &str, dir: &str, tool: &str, last: bool) -> Result<Held, Refusal> {
        let mkdir = |error: &io::Error| failure(error, "mkdir", Some(dir));
        let taken = || node(if last { EEXIST } else { ENOTDIR }, "mkdir", Some(dir));
        // Twice at most: a name that somebody takes in between is opened like one that was there.
        for _ in 0..2 {
            // A folder that may not be listed is still a folder.
            let opened =
                hold(dir, Want::Entries, true).or_else(|error| match error.raw_os_error() {
                    Some(ACCESS_DENIED) => hold(dir, Want::Facts, true),
                    _ => Err(error),
                });
            let error = match opened {
                Ok(there) if !is_folder(&there) => return Err(taken()),
                Ok(there) => {
                    self.admit(&there, input, dir, Some(tool))?;
                    return Ok(there);
                }
                Err(error) if !absent(&error) => return Err(mkdir(&error)),
                Err(error) => error,
            };
            let Some(parent) = paths::parent(dir) else {
                return Err(mkdir(&error));
            };
            let above = self.folder(input, parent, tool, false)?;
            let name = paths::file_name(dir);
            // Where the new folder will be. Server configuration gets nothing new.
            let real = above.real.as_deref().map(|above| paths::join(above, name));
            if self.blocked(dir, real.as_deref()) {
                return Err(self.denied(tool, dir));
            }
            let new = Request {
                access: LIST_DIRECTORY,
                share: SHARE_ALL,
                existing: Existing::Create,
                kind: Kind::Directory,
            };
            match handles::open_in(&above.file, OsStr::new(name), new) {
                Ok(file) => {
                    let made = held(file);
                    self.admit(&made, input, dir, Some(tool))?;
                    return Ok(made);
                }
                Err(error) if error.raw_os_error() == Some(NAME_TAKEN) => {}
                Err(error) => return Err(mkdir(&error)),
            }
        }
        Err(taken())
    }
}
