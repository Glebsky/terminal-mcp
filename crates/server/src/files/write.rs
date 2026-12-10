//! The tools that change files. A path is judged by its name first, as for the read-only tools
//! (`place`). What changes is then reached through an open folder whose place was asked of its
//! handle: a name is made under that folder and not under a path, so a folder that is swapped for a
//! link after it was judged gets nothing. This is stricter than the reference, which works by name.
use super::{
    FILE_COPY, Files,
    audit::Noted,
    error::{EEXIST, EINVAL, EISDIR, ENOTDIR, EPERM, Refusal, absent, errno, failure, moved, node},
    fingerprint, fingerprint_of,
    held::{Held, Want, enter, held, hold, is_folder, link, verbatim},
};
use mcp_terminal_core::{FILE_MKDIR, FILE_REPLACE, FILE_WRITE, json::Json, paths, text};
use mcp_terminal_handles::{self as handles, Existing, Kind, Request};
use std::{
    collections::hash_map::RandomState,
    ffi::OsStr,
    fs::{File, OpenOptions},
    hash::BuildHasher,
    io::{self, Read, Write},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::Duration,
};

// Rights, sharing and errors as Windows counts them.
pub(super) const LIST_DIRECTORY: u32 = 0x0001;
const FILE_APPEND_DATA: u32 = 0x0004;
const GENERIC_WRITE: u32 = 0x4000_0000;
pub(super) const DELETE: u32 = 0x0001_0000;
/// What the reference tries a rename again after.
const BUSY: [&str; 3] = ["EPERM", "EBUSY", "EACCES"];
pub(super) const SHARE_ALL: u32 = 7;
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
        let record = self.history.begin(FILE_MKDIR, &[&target])?;
        self.folder(input, &target, FILE_MKDIR, true)?;
        record.commit(self);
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
    /// The way up to the first folder that is there is a loop, so a path may be as deep as it likes.
    pub(super) fn folder(
        &self,
        input: &str,
        dir: &str,
        tool: &str,
        last: bool,
    ) -> Result<Held, Refusal> {
        let taken = |at: &str, asked: bool| {
            let code = if asked { EEXIST } else { ENOTDIR };
            node(code, "mkdir", Some(at))
        };
        // Up, to the first folder that is there. What is missing on the way is remembered.
        let mut missing: Vec<&str> = Vec::new();
        let mut at = dir;
        let mut above = loop {
            let asked = last && missing.is_empty();
            let error = match there(at) {
                Ok(found) if !is_folder(&found) => return Err(taken(at, asked)),
                Ok(found) => {
                    self.admit(&found, input, at, Some(tool))?;
                    break found;
                }
                Err(error) if !absent(&error) => return Err(failure(&error, "mkdir", Some(at))),
                Err(error) => error,
            };
            let Some(parent) = paths::parent(at) else {
                return Err(failure(&error, "mkdir", Some(at)));
            };
            missing.push(at);
            at = parent;
        };
        // Down again: each missing folder is made under the open one above it.
        while let Some(dir) = missing.pop() {
            let asked = last && missing.is_empty();
            above = self.made(&above, (input, dir), tool, asked)?;
        }
        Ok(above)
    }
    /// The folder `dir`, made under `above`, the open folder it belongs to. A name that somebody
    /// takes in between is opened like one that was there.
    fn made(
        &self,
        above: &Held,
        (input, dir): (&str, &str),
        tool: &str,
        asked: bool,
    ) -> Result<Held, Refusal> {
        let mkdir = |error: &io::Error| failure(error, "mkdir", Some(dir));
        let taken = || node(if asked { EEXIST } else { ENOTDIR }, "mkdir", Some(dir));
        let name = paths::file_name(dir);
        // Where the new folder will be. Server configuration gets nothing new.
        let real = above.real.as_deref().map(|above| paths::join(above, name));
        if self.blocked(dir, real.as_deref()) {
            return Err(self.denied(tool, dir));
        }
        // Twice at most: once for a name that was taken and then let go again.
        for _ in 0..2 {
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
            match there(dir) {
                Ok(found) if !is_folder(&found) => return Err(taken()),
                Ok(found) => {
                    self.admit(&found, input, dir, Some(tool))?;
                    return Ok(found);
                }
                Err(error) if !absent(&error) => return Err(mkdir(&error)),
                Err(_) => {}
            }
        }
        Err(taken())
    }
}

/// What has the path `dir`, opened as a folder is. A folder that may not be listed is still a folder.
fn there(dir: &str) -> io::Result<Held> {
    hold(dir, Want::Entries, true).or_else(|error| match error.raw_os_error() {
        Some(ACCESS_DENIED) => hold(dir, Want::Facts, true),
        _ => Err(error),
    })
}

/// A file by its name in an open folder, with what is said about it: what the caller asked for,
/// the path that was judged for it and the tool that asks.
struct Named<'a> {
    dir: &'a Held,
    name: &'a str,
    input: &'a str,
    target: &'a str,
    tool: &'a str,
}

impl Named<'_> {
    /// Whether a folder, or a link to one, has the name.
    fn is_folder(&self) -> bool {
        let facts = Request {
            access: 0,
            share: SHARE_ALL,
            existing: Existing::Open,
            kind: Kind::Either,
        };
        let itself = handles::open_in(&self.dir.file, OsStr::new(self.name), facts);
        itself.is_ok_and(|itself| is_folder(&held(itself)))
    }
}

fn refused(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ACCESS_DENIED)
}

/// Whether a rename failed in a way the reference tries again after.
fn busy(error: &io::Error) -> bool {
    BUSY.contains(&errno(error, "rename").0)
}

/// A number for the name of a temporary file. It differs from call to call and from run to run.
fn unique() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    RandomState::new().hash_one(NEXT.fetch_add(1, Ordering::Relaxed)) as u32
}

impl Files {
    /// `file_write`: the whole file, or more at its end. Folders that are missing above it are made.
    pub fn write(
        &self,
        input: &str,
        cwd: &str,
        data: &str,
        base64: bool,
        append: bool,
        expected: Option<&str>,
    ) -> Result<Json, Refusal> {
        let (target, _) = self.place(input, cwd, FILE_WRITE, false)?;
        self.write_at(input, target, data, base64, append, expected)
    }
    /// SPEC-016 FR-4: the file `target` is still the version with the fingerprint `expected`.
    fn unchanged(&self, input: &str, target: &str, expected: &str) -> Result<(), Refusal> {
        let opened = match hold(target, Want::Bytes, true) {
            Ok(opened) => opened,
            Err(error) if absent(&error) => return Err(Refusal::Conflict(input.to_owned())),
            Err(error) => return Err(failure(&error, "open", Some(target))),
        };
        self.admit(&opened, input, target, Some(FILE_WRITE))?;
        if is_folder(&opened) {
            return Err(node(EISDIR, "open", Some(target)));
        }
        let mut file = opened.file;
        let now = fingerprint(&mut file).map_err(|error| failure(&error, "read", None))?;
        if now.eq_ignore_ascii_case(expected.trim()) {
            Ok(())
        } else {
            Err(Refusal::Conflict(input.to_owned()))
        }
    }
    /// What `write` answers about `target`, the path `place` let through for `input`.
    pub(super) fn write_at(
        &self,
        input: &str,
        target: String,
        data: &str,
        base64: bool,
        append: bool,
        expected: Option<&str>,
    ) -> Result<Json, Refusal> {
        let decoded;
        let bytes = if base64 {
            decoded = text::base64_lenient(data);
            decoded.as_slice()
        } else {
            data.as_bytes()
        };
        let size = bytes.len() as u64;
        if size > self.max_bytes {
            return Err(Refusal::TooLarge {
                what: "Write",
                most: self.max_bytes,
            });
        }
        {
            let _turn = self.queues.wait(&[&target], &self.home);
            if let Some(expected) = expected {
                self.unchanged(input, &target, expected)?;
            }
            let record = self.history.begin(FILE_WRITE, &[&target])?;
            let (dir, name) = self.above(input, &target, FILE_WRITE, None)?;
            let file = Named {
                dir: &dir,
                name,
                input,
                target: &target,
                tool: FILE_WRITE,
            };
            if append {
                self.append(&file, bytes)?;
            } else {
                self.swap(&file, bytes)?;
            }
            record.commit(self);
        }
        let noted = [
            ("path", Noted::Text(&target)),
            ("bytes", Noted::Count(size)),
            ("appended", Noted::Flag(append)),
        ];
        self.audit(FILE_WRITE, &noted);
        Ok(Json::Map(vec![
            ("path", Json::Str(target)),
            ("bytes_written", Json::Num(size)),
            ("appended", Json::Bool(append)),
        ]))
    }
    /// The open folder that holds `target`, and the name of `target` in it. `call` is what the
    /// reference calls first for `target`: a folder that is missing fails that call. Without one,
    /// folders that are missing are made, as `mkdir` makes them.
    pub(super) fn above<'a>(
        &self,
        input: &str,
        target: &'a str,
        tool: &str,
        call: Option<&'static str>,
    ) -> Result<(Held, &'a str), Refusal> {
        let Some(parent) = paths::parent(target) else {
            return Err(node(EPERM, call.unwrap_or("open"), Some(target)));
        };
        let dir = match call {
            None => self.folder(input, parent, tool, true)?,
            Some(call) => {
                let dir = enter(parent, true);
                let dir = dir.map_err(|error| failure(&error, call, Some(target)))?;
                self.admit(&dir, input, parent, Some(tool))?;
                dir
            }
        };
        let name = paths::file_name(target);
        // By where the folder is, the name may be server configuration that its path did not show.
        let real = dir.real.as_deref().map(|dir| paths::join(dir, name));
        if self.blocked(target, real.as_deref()) {
            return Err(self.denied(tool, target));
        }
        Ok((dir, name))
    }
    /// More at the end of a file (`appendFile` of the reference). A file that is not there is made.
    fn append(&self, file: &Named<'_>, bytes: &[u8]) -> Result<(), Refusal> {
        let more = Request {
            access: FILE_APPEND_DATA,
            share: SHARE_ALL,
            existing: Existing::OpenOrCreate,
            kind: Kind::File,
        };
        let opened = match handles::open_in(&file.dir.file, OsStr::new(file.name), more) {
            Ok(opened) => opened,
            // The reference opens a folder, and fails when it writes to it.
            Err(error) if refused(&error) && file.is_folder() => {
                return if bytes.is_empty() {
                    Ok(())
                } else {
                    Err(node(EISDIR, "write", None))
                };
            }
            Err(error) => return Err(failure(&error, "open", Some(file.target))),
        };
        let mut options = OpenOptions::new();
        options.append(true);
        let mut opened = self.led(file, opened, &options)?;
        let written = opened.write_all(bytes);
        written.map_err(|error| failure(&error, "write", None))
    }
    /// The whole of a file (`atomicWrite` of the reference): written to a new file beside it, which
    /// then takes its name, so a reader sees the old file or the new one and never a part of one.
    /// When another program keeps the name through every attempt, the bytes are written in place.
    fn swap(&self, file: &Named<'_>, bytes: &[u8]) -> Result<(), Refusal> {
        let beside = format!(".{}.{}.{:08x}.tmp", file.name, std::process::id(), unique());
        let path = paths::join(paths::parent(file.target).unwrap_or(file.target), &beside);
        let new = Request {
            access: GENERIC_WRITE | DELETE,
            share: SHARE_ALL,
            existing: Existing::Create,
            kind: Kind::File,
        };
        let made = handles::open_in(&file.dir.file, OsStr::new(&beside), new);
        let mut temp = made.map_err(|error| failure(&error, "open", Some(&path)))?;
        if let Err(error) = temp.write_all(bytes) {
            if let Err(stays) = handles::remove(&temp) {
                self.left("file_write left a temporary file", &path, &stays);
            }
            return Err(failure(&error, "write", None));
        }
        // Antivirus, indexers and editors hold a file for a moment: five more attempts, each after
        // twice the pause of the one before.
        let mut pause = Duration::from_millis(40);
        let kept = loop {
            let name = OsStr::new(file.name);
            let Err(error) = handles::rename_into(&temp, &file.dir.file, name, true) else {
                return Ok(());
            };
            if !busy(&error) || pause > Duration::from_millis(640) {
                break error;
            }
            thread::sleep(pause);
            pause *= 2;
        };
        let removed = handles::remove(&temp);
        drop(temp);
        if let Err(stays) = removed {
            self.left("file_write left a temporary file", &path, &stays);
        }
        if !busy(&kept) {
            return Err(moved(&kept, &path, file.target));
        }
        self.in_place(file, bytes)
    }
    /// The whole of a file written into the file itself (`writeFile` of the reference), for a name
    /// that another program does not let go of. A reader may see the file half written.
    fn in_place(&self, file: &Named<'_>, bytes: &[u8]) -> Result<(), Refusal> {
        let whole = Request {
            access: GENERIC_WRITE,
            share: SHARE_ALL,
            existing: Existing::OpenOrCreate,
            kind: Kind::File,
        };
        let opened = match handles::open_in(&file.dir.file, OsStr::new(file.name), whole) {
            Ok(opened) => opened,
            Err(error) if refused(&error) && file.is_folder() => {
                return Err(node(EISDIR, "open", Some(file.target)));
            }
            Err(error) => return Err(failure(&error, "open", Some(file.target))),
        };
        let mut options = OpenOptions::new();
        options.write(true);
        let mut opened = self.led(file, opened, &options)?;
        let written = opened.set_len(0).and_then(|()| opened.write_all(bytes));
        written.map_err(|error| failure(&error, "write", None))
    }
    /// A file that was opened under its folder, or what it leads to when it is a link to a file,
    /// which the reference follows. What a link leads to is opened by its path with `options`, is
    /// never made, and is judged by where its handle is before anything is written to it.
    fn led(&self, file: &Named<'_>, opened: File, options: &OpenOptions) -> Result<File, Refusal> {
        let opened = held(opened);
        if !link(&opened) {
            return Ok(opened.file);
        }
        drop(opened);
        let to = options.open(verbatim(file.target));
        let to = held(to.map_err(|error| failure(&error, "open", Some(file.target)))?);
        self.admit(&to, file.input, file.target, Some(file.tool))?;
        Ok(to.file)
    }
}

impl Files {
    /// `file_replace`: one text in a file for another. The rest of the file stays as it is.
    pub fn replace(
        &self,
        input: &str,
        cwd: &str,
        find: &str,
        with: &str,
        every: bool,
        expected: Option<&str>,
    ) -> Result<Json, Refusal> {
        let (target, _) = self.place(input, cwd, FILE_REPLACE, false)?;
        self.replace_at(input, target, find, with, every, expected)
    }
    /// What `replace` answers about `target`, the path `place` let through for `input`.
    pub(super) fn replace_at(
        &self,
        input: &str,
        target: String,
        find: &str,
        with: &str,
        every: bool,
        expected: Option<&str>,
    ) -> Result<Json, Refusal> {
        // From the read to the write: two edits of one file never start from the same text.
        let _turn = self.queues.wait(&[&target], &self.home);
        let original = self.whole(input, &target)?;
        if let Some(expected) = expected
            && !fingerprint_of(original.as_bytes()).eq_ignore_ascii_case(expected.trim())
        {
            return Err(Refusal::Conflict(input.to_owned()));
        }
        let places = original.matches(find).count() as u64;
        if places == 0 {
            // A call that is sent again after its first attempt landed is told so, and is no error.
            if !every && !with.is_empty() && original.matches(with).count() == 1 {
                let noted = [
                    ("path", Noted::Text(&target)),
                    ("replacements", Noted::Count(0)),
                    ("alreadyApplied", Noted::Flag(true)),
                ];
                self.audit(FILE_REPLACE, &noted);
                return Ok(Json::Map(vec![
                    ("path", Json::Str(target)),
                    ("replacements", Json::Num(0)),
                    ("already_applied", Json::Bool(true)),
                ]));
            }
            return Err(Refusal::NotFound(input.to_owned()));
        }
        if places > 1 && !every {
            return Err(Refusal::Repeated {
                times: places,
                input: input.to_owned(),
            });
        }
        // The new text is taken as it is written: nothing in it stands for a part of the old one.
        let (updated, replaced) = if every {
            (original.replace(find, with), places)
        } else {
            (original.replacen(find, with, 1), 1)
        };
        if updated.len() as u64 > self.max_bytes {
            return Err(Refusal::TooLarge {
                what: "Result",
                most: self.max_bytes,
            });
        }
        {
            let record = self.history.begin(FILE_REPLACE, &[&target])?;
            let (dir, name) = self.above(input, &target, FILE_REPLACE, Some("open"))?;
            let file = Named {
                dir: &dir,
                name,
                input,
                target: &target,
                tool: FILE_REPLACE,
            };
            self.swap(&file, updated.as_bytes())?;
            record.commit(self);
        }
        let noted = [
            ("path", Noted::Text(&target)),
            ("replacements", Noted::Count(replaced)),
        ];
        self.audit(FILE_REPLACE, &noted);
        Ok(Json::Map(vec![
            ("path", Json::Str(target)),
            ("replacements", Json::Num(replaced)),
        ]))
    }
    /// The text of a file that is to be changed, read whole from a handle that was judged by where
    /// it is. The handle is closed before the file is written anew.
    fn whole(&self, input: &str, target: &str) -> Result<String, Refusal> {
        let opened = hold(target, Want::Bytes, true).map_err(|error| {
            // The reference asks what is there before it opens it.
            let call = if absent(&error) { "stat" } else { "open" };
            failure(&error, call, Some(target))
        })?;
        self.admit(&opened, input, target, Some(FILE_REPLACE))?;
        if is_folder(&opened) {
            return Err(node(EISDIR, "read", None));
        }
        let mut file = opened.file;
        let facts = file.metadata();
        let size = facts.map_err(|error| failure(&error, "fstat", None))?.len();
        if size > self.max_bytes {
            return Err(Refusal::TooLarge {
                what: "File",
                most: self.max_bytes,
            });
        }
        let mut bytes = Vec::new();
        let read = file.read_to_end(&mut bytes);
        read.map_err(|error| failure(&error, "read", None))?;
        // Read as other text and written back, every letter outside ASCII would be lost.
        String::from_utf8(bytes).map_err(|_| Refusal::NotUtf8(input.to_owned()))
    }

    /// SPEC-016 FR-5: a series of edits of one file, in their order, all of them or none. Each is
    /// `(target, replacement, allow_multiple)`. The file is written once.
    pub fn replace_many(
        &self,
        input: &str,
        cwd: &str,
        edits: &[(String, String, bool)],
        expected: Option<&str>,
    ) -> Result<Json, Refusal> {
        let (target, _) = self.place(input, cwd, FILE_REPLACE, false)?;
        let _turn = self.queues.wait(&[&target], &self.home);
        let original = self.whole(input, &target)?;
        if let Some(expected) = expected
            && !fingerprint_of(original.as_bytes()).eq_ignore_ascii_case(expected.trim())
        {
            return Err(Refusal::Conflict(input.to_owned()));
        }
        let mut text = original;
        let mut replaced = 0u64;
        for (at, (find, with, every)) in edits.iter().enumerate() {
            let fail = |why: Refusal| Refusal::Edit {
                index: at + 1,
                why: Box::new(why),
            };
            let places = text.matches(find.as_str()).count() as u64;
            if places == 0 {
                return Err(fail(Refusal::NotFound(input.to_owned())));
            }
            if places > 1 && !every {
                return Err(fail(Refusal::Repeated {
                    times: places,
                    input: input.to_owned(),
                }));
            }
            // The text is taken as it is: a BOM and the line ends stay as they were.
            text = if *every {
                text.replace(find.as_str(), with)
            } else {
                text.replacen(find.as_str(), with, 1)
            };
            replaced += if *every { places } else { 1 };
            if text.len() as u64 > self.max_bytes {
                return Err(fail(Refusal::TooLarge {
                    what: "Result",
                    most: self.max_bytes,
                }));
            }
        }
        {
            let record = self.history.begin(FILE_REPLACE, &[&target])?;
            let (dir, name) = self.above(input, &target, FILE_REPLACE, Some("open"))?;
            let file = Named {
                dir: &dir,
                name,
                input,
                target: &target,
                tool: FILE_REPLACE,
            };
            self.swap(&file, text.as_bytes())?;
            record.commit(self);
        }
        let noted = [
            ("path", Noted::Text(&target)),
            ("edits", Noted::Count(edits.len() as u64)),
            ("replacements", Noted::Count(replaced)),
        ];
        self.audit(FILE_REPLACE, &noted);
        Ok(Json::Map(vec![
            ("path", Json::Str(target)),
            ("edits", Json::Num(edits.len() as u64)),
            ("replacements", Json::Num(replaced)),
        ]))
    }

    /// SPEC-016 FR-2: `file_copy`, one regular file; the source stays as it is. The copy is written
    /// beside its destination and then takes its name, as `file_write` writes a whole file.
    pub fn copy(
        &self,
        source: &str,
        destination: &str,
        cwd: &str,
        overwrite: bool,
    ) -> Result<Json, Refusal> {
        let (from, _) = self.place(source, cwd, FILE_COPY, false)?;
        let (to, _) = self.place(destination, cwd, FILE_COPY, false)?;
        if paths::policy_key(&from, &self.home) == paths::policy_key(&to, &self.home) {
            return Err(node(EINVAL, "copyfile", Some(&to)));
        }
        let _turn = self.queues.wait(&[&from, &to], &self.home);
        // The source itself, a link not followed: links and folders are not copied.
        let opened = hold(&from, Want::Bytes, false)
            .map_err(|error| failure(&error, "copyfile", Some(&from)))?;
        self.admit(&opened, source, &from, Some(FILE_COPY))?;
        if is_folder(&opened) {
            return Err(node(EISDIR, "copyfile", Some(&from)));
        }
        if link(&opened) {
            return Err(node(EINVAL, "copyfile", Some(&from)));
        }
        let mut file = opened.file;
        let size = file
            .metadata()
            .map_err(|error| failure(&error, "fstat", None))?
            .len();
        if size > self.max_bytes {
            return Err(Refusal::TooLarge {
                what: "File",
                most: self.max_bytes,
            });
        }
        let mut bytes = Vec::new();
        let read = file.read_to_end(&mut bytes);
        read.map_err(|error| failure(&error, "read", None))?;
        drop(file);
        // The folder of the copy must be there; what has its name already is looked at, not followed.
        let (dir, name) = self.above(destination, &to, FILE_COPY, Some("copyfile"))?;
        let facts = Request {
            access: 0,
            share: SHARE_ALL,
            existing: Existing::Open,
            kind: Kind::Either,
        };
        let overwritten = match handles::open_in(&dir.file, OsStr::new(name), facts) {
            Ok(found) => {
                let found = held(found);
                if is_folder(&found) {
                    return Err(node(EISDIR, "copyfile", Some(&to)));
                }
                if link(&found) {
                    return Err(node(EINVAL, "copyfile", Some(&to)));
                }
                if !overwrite {
                    return Err(node(EEXIST, "copyfile", Some(&to)));
                }
                true
            }
            Err(error) if absent(&error) => false,
            Err(error) => return Err(failure(&error, "copyfile", Some(&to))),
        };
        {
            let record = self.history.begin(FILE_COPY, &[&to])?;
            let copy = Named {
                dir: &dir,
                name,
                input: destination,
                target: &to,
                tool: FILE_COPY,
            };
            self.swap(&copy, &bytes)?;
            record.commit(self);
        }
        let noted = [
            ("source", Noted::Text(&from)),
            ("path", Noted::Text(&to)),
            ("bytes", Noted::Count(size)),
            ("overwritten", Noted::Flag(overwritten)),
        ];
        self.audit(FILE_COPY, &noted);
        Ok(Json::Map(vec![
            ("source", Json::Str(from)),
            ("destination", Json::Str(to)),
            ("bytes", Json::Num(size)),
            ("overwritten", Json::Bool(overwritten)),
        ]))
    }
}
