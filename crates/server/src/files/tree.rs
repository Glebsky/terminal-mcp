//! The tools that take a whole tree: `file_move` and `file_delete`. What moves or goes is opened by
//! its name under an open folder that was judged, a link itself and never what it leads to, and is
//! then renamed or removed through that handle. A folder is emptied from handle to handle.
use super::{
    Files,
    audit::Noted,
    error::{Refusal, absent, failure, moved},
    held::{Found, Held, held, is_folder, link, scan},
    write::{DELETE, LIST_DIRECTORY, SHARE_ALL},
};
use mcp_terminal_core::{FILE_DELETE, FILE_MOVE, json::Json, paths};
use mcp_terminal_handles::{self as handles, Existing, Kind, Request};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    time::{SystemTime, UNIX_EPOCH},
    vec,
};

/// What has `name` in the open folder `parent`, opened itself so that it can be removed or renamed.
/// `list`: also so that its entries can be read.
fn grip(parent: &File, name: &str, list: bool) -> io::Result<Held> {
    let wanted = Request {
        access: if list {
            DELETE | LIST_DIRECTORY
        } else {
            DELETE
        },
        share: SHARE_ALL,
        existing: Existing::Open,
        kind: Kind::Either,
    };
    handles::open_in(parent, OsStr::new(name), wanted).map(held)
}

/// A folder on the way down a tree that is being removed: open, with what is left in it.
struct Level {
    folder: Held,
    path: String,
    /// It is a folder that is no link, and was read.
    entered: bool,
    rest: vec::IntoIter<Found>,
}

/// A folder that is no link: nothing else is entered.
fn real_folder(held: &Held) -> bool {
    is_folder(held) && !link(held)
}

impl Files {
    /// Removes `object`, which was opened under `name` in `parent`, has the path `path` and was
    /// judged by where it is. A folder goes with all that is in it. A link goes itself: what it leads
    /// to is not entered. Whatever is opened on the way is judged by where it is before it is touched.
    /// The folders on the way down are kept in a list and not on the call stack, so a tree may be as
    /// deep as its paths allow.
    fn wipe(
        &self,
        parent: &File,
        name: &str,
        object: Held,
        (input, path): (&str, &str),
    ) -> Result<(), Refusal> {
        let mut levels: Vec<Level> = Vec::new();
        levels.extend(self.emptied(parent, name, object, (input, path))?);
        while let Some(top) = levels.last_mut() {
            let Some(entry) = top.rest.next() else {
                // Nothing is left in it: it goes itself.
                let call = if top.entered { "rmdir" } else { "unlink" };
                let gone = handles::remove(&top.folder.file);
                gone.map_err(|error| failure(&error, call, Some(&top.path)))?;
                levels.pop();
                continue;
            };
            let below = paths::join(&top.path, &entry.name);
            let inner = match grip(&top.folder.file, &entry.name, false) {
                Ok(inner) => inner,
                // It went in between, which is what was wanted.
                Err(error) if absent(&error) => continue,
                Err(error) => return Err(failure(&error, "unlink", Some(&below))),
            };
            self.admit(&inner, input, &below, Some(FILE_DELETE))?;
            let deeper = self.emptied(&top.folder.file, &entry.name, inner, (input, &below))?;
            levels.extend(deeper);
        }
        Ok(())
    }
    /// The first half of removing `object`. What is no folder goes at once. A folder is opened again
    /// for its entries, is asked again where and what it is, and is returned to be emptied.
    fn emptied(
        &self,
        parent: &File,
        name: &str,
        object: Held,
        (input, path): (&str, &str),
    ) -> Result<Option<Level>, Refusal> {
        if !real_folder(&object) {
            let gone = handles::remove(&object.file);
            return gone
                .map(|()| None)
                .map_err(|error| failure(&error, "unlink", Some(path)));
        }
        drop(object);
        let unread = |error: io::Error| failure(&error, "scandir", Some(path));
        let folder = grip(parent, name, true).map_err(unread)?;
        self.admit(&folder, input, path, Some(FILE_DELETE))?;
        // Only a folder that is no link is emptied. A link that took the name goes itself.
        let entered = real_folder(&folder);
        let entries = if entered {
            scan(&folder.file).map_err(unread)?
        } else {
            Vec::new()
        };
        Ok(Some(Level {
            folder,
            path: path.to_owned(),
            entered,
            rest: entries.into_iter(),
        }))
    }
    /// The last word on what is to move or to go with all that is in it. It is open, and is judged
    /// by where its handle is: inside FILES_ROOT, no server configuration and none in it.
    fn guard(&self, object: &Held, input: &str, target: &str, tool: &str) -> Result<(), Refusal> {
        self.admit(object, input, target, Some(tool))?;
        match object.real.as_deref() {
            Some(real) if real_folder(object) && self.holds(target, real) => {
                Err(self.denied(tool, target))
            }
            _ => Ok(()),
        }
    }
    /// `file_move`: another name, in the same folder or in another one, for a file, a folder or a
    /// link itself. With `overwrite`, what has the new name goes.
    pub fn rename(
        &self,
        source: &str,
        destination: &str,
        cwd: &str,
        overwrite: bool,
    ) -> Result<Json, Refusal> {
        let (from, _) = self.place(source, cwd, FILE_MOVE, true)?;
        let (to, _) = self.place(destination, cwd, FILE_MOVE, true)?;
        self.move_at((source, from), (destination, to), overwrite)
    }
    /// What `rename` answers about `from` and `to`, the paths `place` let through for `source` and
    /// `destination`.
    pub(super) fn move_at(
        &self,
        (source, from): (&str, String),
        (destination, to): (&str, String),
        overwrite: bool,
    ) -> Result<Json, Refusal> {
        if from == to {
            return Err(Refusal::Fixed("Source and destination are the same path"));
        }
        let _turn = self.queues.wait(&[&from, &to], &self.home);
        let record = self.history.begin(FILE_MOVE, &[&from, &to])?;
        let (above, name) = self.above(source, &from, FILE_MOVE, Some("lstat"))?;
        let object = grip(&above.file, name, false).map_err(|error| {
            // The reference looks before it moves: what is not there fails the look.
            if absent(&error) {
                failure(&error, "lstat", Some(&from))
            } else {
                moved(&error, &from, &to)
            }
        })?;
        self.guard(&object, source, &from, FILE_MOVE)?;
        // Windows does not tell the case of a name apart: the same thing gets another spelling.
        let respelled = from.to_lowercase() == to.to_lowercase();
        if !respelled && paths::is_inside(&from, &to, &self.home) {
            return Err(Refusal::Fixed("Cannot move a directory into itself"));
        }
        let (dir, name) = self.above(destination, &to, FILE_MOVE, None)?;
        let there = if respelled {
            None
        } else {
            match grip(&dir.file, name, false) {
                Ok(there) => Some(Ok(there)),
                Err(error) if absent(&error) => None,
                // It is there, and cannot be opened to be put aside.
                Err(error) => Some(Err(error)),
            }
        };
        let replaced = there.is_some();
        if replaced && !overwrite {
            return Err(Refusal::Taken(to));
        }
        // What was there is kept under another name until the move is over: a failure loses nothing.
        let mut kept = None;
        if let Some(there) = there {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let stamp = now.map_or(0, |now| now.as_millis());
            let aside = format!("{name}.mcp-backup-{stamp}");
            let path = format!("{to}.mcp-backup-{stamp}");
            let there = there.map_err(|error| moved(&error, &to, &path))?;
            self.guard(&there, destination, &to, FILE_MOVE)?;
            let put = handles::rename_into(&there.file, &dir.file, OsStr::new(&aside), false);
            put.map_err(|error| moved(&error, &to, &path))?;
            kept = Some((there, aside, path));
        }
        if let Err(error) = handles::rename_into(&object.file, &dir.file, OsStr::new(name), false) {
            // What was put aside goes back under its name. When it cannot, the owner is told where it is.
            if let Some((there, _, backup)) = &kept
                && let Err(stays) =
                    handles::rename_into(&there.file, &dir.file, OsStr::new(name), false)
            {
                self.left("file_move left what was at the destination", backup, &stays);
            }
            return Err(moved(&error, &from, &to));
        }
        drop(object);
        record.commit(self);
        // The move is over: a backup that cannot be removed is told, and is no error.
        let left = kept.and_then(|(there, aside, path)| {
            let gone = self.wipe(&dir.file, &aside, there, (destination, &path));
            gone.err().map(|_| path)
        });
        {
            let mut noted = vec![
                ("from", Noted::Text(&from)),
                ("to", Noted::Text(&to)),
                ("overwrite", Noted::Flag(overwrite)),
            ];
            if let Some(left) = &left {
                noted.push(("backupLeft", Noted::Text(left)));
            }
            self.audit(FILE_MOVE, &noted);
        }
        let mut fields = vec![
            ("source", Json::Str(from)),
            ("destination", Json::Str(to)),
            ("replaced", Json::Bool(replaced)),
        ];
        if let Some(left) = left {
            fields.push(("backup_left", Json::Str(left)));
        }
        Ok(Json::Map(fields))
    }
}

impl Files {
    /// `file_delete`: a file, a link itself or, with `recursive`, a folder and all that is in it.
    /// The path that went is answered too, for the working directories that were in it.
    pub fn delete(
        &self,
        input: &str,
        cwd: &str,
        recursive: bool,
    ) -> Result<(Json, String), Refusal> {
        let (target, _) = self.place(input, cwd, FILE_DELETE, true)?;
        let answer = self.delete_at(input, target.clone(), recursive)?;
        Ok((answer, target))
    }
    /// What `delete` answers about `target`, the path `place` let through for `input`.
    pub(super) fn delete_at(
        &self,
        input: &str,
        target: String,
        recursive: bool,
    ) -> Result<Json, Refusal> {
        if paths::parent(&target).is_none() {
            let words = "Refusing to delete a filesystem root directory";
            return Err(Refusal::Fixed(words));
        }
        let root = self.workspace.root();
        let real = self.real_root.as_str();
        let same = self.within(&target, real) && self.within(real, &target);
        if same || self.within(&target, root) {
            let words = "Refusing to delete FILES_ROOT or a directory that contains it";
            return Err(Refusal::Fixed(words));
        }
        let _turn = self.queues.wait(&[&target], &self.home);
        let record = self.history.begin(FILE_DELETE, &[&target])?;
        let (dir, name) = self.above(input, &target, FILE_DELETE, Some("lstat"))?;
        let object = grip(&dir.file, name, false).map_err(|error| {
            // The reference looks before it removes: what is not there fails the look.
            let call = if absent(&error) { "lstat" } else { "unlink" };
            failure(&error, call, Some(&target))
        })?;
        self.guard(&object, input, &target, FILE_DELETE)?;
        if real_folder(&object) && !recursive {
            let words = "recursive=true is required to delete a directory";
            return Err(Refusal::Fixed(words));
        }
        self.wipe(&dir.file, name, object, (input, &target))?;
        record.commit(self);
        let noted = [
            ("path", Noted::Text(&target)),
            ("recursive", Noted::Flag(recursive)),
        ];
        self.audit(FILE_DELETE, &noted);
        Ok(Json::Map(vec![
            ("path", Json::Str(target)),
            ("deleted", Json::Bool(true)),
        ]))
    }
}
