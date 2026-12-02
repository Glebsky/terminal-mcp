//! The read-only file tools on the real disk: where a path leads, whether it may be read, and the
//! answers of `file_stat`, `file_list`, `file_read` and `file_search` with the fields and wording of
//! the TS reference.
//!
//! A path is judged twice. First by its name, as the reference judges it (`locate`): nothing outside
//! FILES_ROOT is opened. Then, once it is open, by where the open handle is (`Held`): a name can be
//! made to lead elsewhere between the two, a handle cannot, and after the second judgment only the
//! handle is read. This is stricter than the reference, which works by name throughout.
use mcp_terminal_core::{
    FILE_READ, FILE_SEARCH, SET_CWD, Workspace,
    json::Json,
    paths,
    protect::{self, Protected},
    search::{self, Glob, Legacy, Query},
    text,
};
use mcp_terminal_handles as handles;
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

/// A recursive listing never descends into these directories.
const SKIPPED: [&str; 2] = ["node_modules", ".git"];
/// A search does not descend into these.
const UNSEARCHED: [&str; 3] = ["node_modules", ".git", "dist"];
/// How many unsearched paths one answer names. All of them are counted.
const NAMED: usize = 50;
// Windows file attributes.
const DIRECTORY: u32 = 0x10;
const REPARSE_POINT: u32 = 0x400;

pub struct Files {
    workspace: Workspace,
    /// Where the server was started: relative settings resolve from it and its `.env` files are private.
    home: String,
    real_root: String,
    protected: Protected,
    max_bytes: u64,
    audit_file: Option<String>,
}

impl Files {
    /// `dotenv`, `audit` and `extra` are the owner's settings as text: the environment file, the audit
    /// file and a `;` separated list of other private paths. Nothing is read from any of them.
    pub fn new(
        workspace: Workspace,
        home: String,
        dotenv: &str,
        audit: &str,
        extra: &str,
        max_bytes: u64,
    ) -> Self {
        let real_root = fs::canonicalize(verbatim(workspace.root()))
            .ok()
            .and_then(plain)
            .unwrap_or_else(|| paths::resolve(&[workspace.root()], &home));
        // Both spellings of a path that belongs to the server: as it is named and where it physically is.
        let forms = |path: &str| {
            let named = paths::policy_key(path, &home);
            match real_target(path, &home).map(|real| paths::policy_key(&real, &home)) {
                Some(real) if real != named => vec![named, real],
                _ => vec![named],
            }
        };
        let mut roots: Vec<String> = Vec::new();
        let mut add = |path: &str| {
            for form in forms(path) {
                if !roots.contains(&form) {
                    roots.push(form);
                }
            }
        };
        add(&paths::join(&home, ".env")); // Private before it exists, too.
        if !dotenv.is_empty() {
            let file = paths::resolve(&[dotenv], &home);
            add(dotenv);
            add(paths::parent(&file).unwrap_or(&file));
        }
        if !audit.is_empty() {
            add(audit);
        }
        for path in extra
            .split(';')
            .map(|path| path.trim_matches(text::js_space))
        {
            if !path.is_empty() {
                add(path);
            }
        }
        // Environment files already there are pinned to where they physically are. Names only, never contents.
        if let Ok(entries) = fs::read_dir(verbatim(&home)) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if protect::env_name(&name) {
                    add(&paths::join(&home, &name));
                }
            }
        }
        let protected = Protected::new(&home, roots, forms(&home));
        let audit_file = (!audit.is_empty()).then(|| paths::resolve(&[audit], &home));
        Self {
            workspace,
            home,
            real_root,
            protected,
            max_bytes,
            audit_file,
        }
    }
    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }
    /// The most one `file_read` returns (`MAX_FILE_BYTES`).
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }
    /// Server configuration. `real` is where `target` physically is, when that is known.
    fn blocked(&self, target: &str, real: Option<&str>) -> bool {
        let named = paths::policy_key(target, &self.home);
        let real = real.map(|real| paths::policy_key(real, &self.home));
        self.protected.blocked(&named, real.as_deref())
    }
    /// The refusal for a path that is, or leads, outside FILES_ROOT.
    fn outside(&self, input: &str) -> String {
        let root = self.workspace.root();
        format!(
            "Access denied: path \"{input}\" is outside sandbox directory ({root}). Set FULL_ACCESS=true to permit arbitrary paths."
        )
    }
    /// The refusal, recorded for the owner, for a tool that wants the content of server configuration.
    fn denied(&self, tool: &str, target: &str) -> String {
        let details = [("tool", Noted::Text(tool)), ("path", Noted::Text(target))];
        self.audit("protected_denied", &details);
        format!("Access denied: \"{target}\" is protected server configuration")
    }
    /// Whether what is open is physically inside FILES_ROOT. Nothing else is read, listed or described.
    fn inside(&self, held: &Held) -> bool {
        let real = held.real.as_deref();
        real.is_some_and(|real| paths::is_inside(&self.real_root, real, &self.home))
    }
    /// The last word on `target`, which `locate` let through by its name for `input`: now it is open,
    /// and it is judged by where the open handle is. `reader` is as for `locate`.
    fn admit(
        &self,
        held: &Held,
        input: &str,
        target: &str,
        reader: Option<&str>,
    ) -> Result<(), String> {
        if !self.inside(held) {
            return Err(self.outside(input));
        }
        match reader {
            Some(tool) if self.blocked(target, held.real.as_deref()) => {
                Err(self.denied(tool, target))
            }
            _ => Ok(()),
        }
    }
    /// One directory of a listing: open, judged by where the handle is, and read through the handle.
    fn level(&self, input: &str, dir: &str) -> Result<(Held, Vec<Found>), String> {
        let scandir = |error: io::Error| failure(&error, "scandir", Some(dir));
        let held = enter(dir, true).map_err(scandir)?;
        if !self.inside(&held) {
            return Err(self.outside(input));
        }
        let found = scan(&held.file).map_err(scandir)?;
        Ok((held, found))
    }
    /// The path a caller means (`resolveTarget` of the reference) and where it physically is. Refused
    /// when either lies outside FILES_ROOT. `reader` names a tool that wants the content: that is also
    /// refused, and recorded, for server configuration. `cwd` is the working directory of the caller.
    fn locate(
        &self,
        input: &str,
        cwd: &str,
        reader: Option<&str>,
    ) -> Result<(String, String), String> {
        let root = self.workspace.root();
        let outside = || self.outside(input);
        let named = input.trim_matches(text::js_space);
        // "/C:/dir" is how some clients spell "C:/dir".
        let mut lead = named.chars();
        let slashed = matches!(lead.next(), Some('/' | '\\'))
            && lead.next().is_some_and(|c| c.is_ascii_alphabetic())
            && lead.next() == Some(':');
        let named = if slashed { &named[1..] } else { named };
        let target = if named.is_empty() {
            cwd.to_owned()
        } else if paths::is_absolute(named) {
            paths::resolve(&[named], &self.home)
        } else {
            // A name that is missing in the working directory but exists under the root means the
            // root. Like the reference, this asks only whether the two names exist.
            let here = paths::resolve(&[cwd, named], &self.home);
            let there = paths::resolve(&[root, named], &self.home);
            let exists = |path: &str| fs::metadata(verbatim(path)).is_ok();
            if here != there && !exists(&here) && exists(&there) {
                there
            } else {
                here
            }
        };
        // Nothing outside the root is opened or described: the name is judged first.
        if !paths::is_inside(root, &target, &self.home) {
            return Err(outside());
        }
        let real = real_target(&target, &self.home)
            .filter(|real| paths::is_inside(&self.real_root, real, &self.home))
            .ok_or_else(&outside)?;
        if let Some(tool) = reader
            && self.blocked(&target, Some(&real))
        {
            return Err(self.denied(tool, &target));
        }
        Ok((target, real))
    }
    /// A trace for the owner, as `auditLog` of the reference leaves it, with nothing secret
    /// in it: one line for the desktop, which reads the output of this process, and one in the audit file.
    fn audit(&self, action: &str, details: &[(&str, Noted<'_>)]) {
        let secrets = self.workspace.secrets();
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let time = text::iso_from_ms(now.map_or(0, |now| now.as_millis() as i64));
        // The line names every value that is not empty; the record in the file holds them all.
        let (mut shown, mut fields) = (Vec::new(), String::new());
        for (key, value) in details {
            let (value, empty) = match value {
                Noted::Text(text) => {
                    let clean = protect::scrub(text, secrets);
                    (Json::quoted(&clean), clean.is_empty())
                }
                Noted::Count(count) => (count.to_string(), false),
            };
            if !empty {
                shown.push(format!("{key}={value}"));
            }
            fields.push_str(&format!(",{}:{value}", Json::quoted(key)));
        }
        {
            let mut out = io::stdout().lock();
            let _ = writeln!(out, "[AUDIT] {time} | {action:<17} | {}", shown.join(" "));
            let _ = out.flush();
        }
        let Some(file) = &self.audit_file else { return };
        let record = format!(
            "{{\"timestamp\":{},\"action\":{}{fields}}}\n",
            Json::quoted(&time),
            Json::quoted(action)
        );
        let written = OpenOptions::new()
            .append(true)
            .create(true)
            .open(verbatim(file))
            .and_then(|mut log| log.write_all(record.as_bytes()));
        if let Err(error) = written {
            let _ = writeln!(
                io::stderr(),
                "[AUDIT] Failed to write AUDIT_LOG_FILE: {error}"
            );
        }
    }

    /// `file_stat`: metadata only, so server configuration is described too, marked as protected.
    pub fn stat(&self, input: &str, cwd: &str) -> Result<Json, String> {
        let (target, _) = self.locate(input, cwd, None)?;
        self.stat_at(input, &target)
    }
    /// What `stat` answers about `target`, the path `locate` let through for `input`.
    fn stat_at(&self, input: &str, target: &str) -> Result<Json, String> {
        let lstat = |error: io::Error| failure(&error, "lstat", Some(target));
        // The path itself, a link not followed: open, judged by where the handle is, described from it.
        let itself = hold(target, Want::Facts, false).map_err(lstat)?;
        self.admit(&itself, input, target, None)?;
        let own = itself.file.metadata().map_err(lstat)?;
        let kind = |meta: &Metadata| if meta.is_dir() { "directory" } else { "file" };
        // A link is described by what it leads to, as `stat` after `lstat` does in the reference. What
        // it leads to is opened and judged in the same way.
        let to = if own.file_type().is_symlink() {
            let to = hold(target, Want::Facts, true).ok();
            if let Some(to) = &to {
                self.admit(to, input, target, None)?;
            }
            Some(to)
        } else {
            None
        };
        let real = match &to {
            Some(Some(to)) => to.real.as_deref(),
            _ => itself.real.as_deref(),
        };
        let mut fields = vec![("path", Json::Str(target.to_owned()))];
        if self.blocked(target, real) {
            fields.push(("protected", Json::Bool(true)));
        }
        let led = to.map(|to| to.and_then(|to| to.file.metadata().ok()));
        match &led {
            None => fields.push(("type", Json::Str(kind(&own).to_owned()))),
            Some(to) => {
                fields.push(("type", Json::Str("symlink".to_owned())));
                let target_type = to.as_ref().map_or("missing", kind);
                fields.push(("target_type", Json::Str(target_type.to_owned())));
                if let Some(name) = handles::link_target(&itself.file).ok().and_then(plain) {
                    fields.push(("link_target", Json::Str(name)));
                }
            }
        }
        // A link that leads nowhere is refused by `locate`; should one get here, it is described by itself.
        let shown = led.flatten().unwrap_or(own);
        let form: u64 = if shown.file_type().is_symlink() {
            0o120000
        } else if shown.is_dir() {
            0o040000
        } else {
            0o100000
        };
        let access = if shown.permissions().readonly() {
            0o444
        } else {
            0o666
        };
        let size = if shown.is_dir() { 0 } else { shown.len() };
        fields.push(("size", Json::Num(size)));
        fields.push(("created_at", Json::Str(stamp(shown.created()))));
        fields.push(("modified_at", Json::Str(stamp(shown.modified()))));
        fields.push(("mode", Json::Num(form | access)));
        Ok(Json::Map(fields))
    }

    /// `workspace_set_cwd`: the directory `input` names, spelled as it resolves. It is a place to work
    /// in, so server configuration is refused, and recorded, as for a read.
    pub fn set_cwd(&self, input: &str, cwd: &str) -> Result<String, String> {
        let (target, _) = self.locate(input, cwd, Some(SET_CWD))?;
        self.set_cwd_at(input, target)
    }
    /// What `set_cwd` answers about `target`, the path `locate` let through for `input`.
    fn set_cwd_at(&self, input: &str, target: String) -> Result<String, String> {
        let Ok(held) = hold(&target, Want::Facts, true) else {
            return Err(format!("Directory not found: {target}"));
        };
        self.admit(&held, input, &target, Some(SET_CWD))?;
        match held.file.metadata() {
            Err(_) => Err(format!("Directory not found: {target}")),
            Ok(found) if !found.is_dir() => Err(format!("Not a directory: {target}")),
            Ok(_) => Ok(target),
        }
    }

    /// `file_list`: one page of a directory, or of the tree below it, starting `offset` entries in.
    pub fn list(
        &self,
        input: &str,
        cwd: &str,
        recursive: bool,
        max: u64,
        offset: u64,
    ) -> Result<Json, String> {
        let (root, _) = self.locate(input, cwd, None)?;
        self.list_at(input, root, recursive, max, offset)
    }
    /// What `list` answers about `root`, the path `locate` let through for `input`.
    fn list_at(
        &self,
        input: &str,
        root: String,
        recursive: bool,
        max: u64,
        offset: u64,
    ) -> Result<Json, String> {
        let mut entries: Vec<Json> = Vec::new();
        let (mut truncated, mut seen) = (false, 0u64);
        // Depth first in directory order, like the recursion of the reference. A directory is read in
        // full when it is entered, so one that cannot be read fails the call at the same point. It is
        // read through its handle, which stays open while its entries are looked at.
        let (top, found) = self.level(input, &root)?;
        let protected = self.blocked(&root, top.real.as_deref());
        let mut levels = vec![(root.clone(), top, found.into_iter())];
        while let Some((dir, held, rest)) = levels.last_mut() {
            let Some(found) = rest.next() else {
                levels.pop();
                continue;
            };
            if entries.len() as u64 >= max {
                // The page is full and something is left: the caller continues from next_offset.
                truncated = true;
                levels.pop();
                continue;
            }
            let path = paths::join(dir, &found.name);
            let kind = if found.link {
                "symlink"
            } else if found.dir {
                "directory"
            } else {
                "file"
            };
            if seen >= offset {
                let mut item = vec![
                    ("path", Json::Str(path.clone())),
                    ("type", Json::Str(kind.to_owned())),
                ];
                // What the entry is and where it leads is asked of a handle of its own.
                let (opened, real) = leads(held, &found.name, &path);
                if kind == "file"
                    && let Some(opened) = opened.filter(|opened| self.inside(opened))
                    && let Ok(meta) = opened.file.metadata()
                {
                    item.push(("size", Json::Num(meta.len())));
                }
                if self.blocked(&path, real.as_deref()) {
                    item.push(("protected", Json::Bool(true)));
                }
                entries.push(Json::Map(item));
            }
            seen += 1;
            // A link to a directory is reported, never followed.
            if recursive && kind == "directory" && !SKIPPED.contains(&found.name.as_str()) {
                let (held, inner) = self.level(input, &path)?;
                levels.push((path, held, inner.into_iter()));
            }
        }
        let mut fields = vec![("root", Json::Str(root.clone()))];
        if protected {
            fields.push(("protected", Json::Bool(true)));
        }
        let count = entries.len() as u64;
        fields.push(("entries", Json::List(entries)));
        fields.push(("truncated", Json::Bool(truncated)));
        if truncated {
            fields.push(("next_offset", Json::Num(offset + count)));
        }
        Ok(Json::Map(fields))
    }

    /// `file_read`: one chunk of at most `MAX_FILE_BYTES`. A UTF-8 chunk never splits a character.
    pub fn read(
        &self,
        input: &str,
        cwd: &str,
        base64: bool,
        offset: u64,
        length: Option<u64>,
    ) -> Result<Json, String> {
        let (target, _) = self.locate(input, cwd, Some(FILE_READ))?;
        self.read_at(input, &target, base64, offset, length)
    }
    /// What `read` answers about `target`, the path `locate` let through for `input`.
    fn read_at(
        &self,
        input: &str,
        target: &str,
        base64: bool,
        offset: u64,
        length: Option<u64>,
    ) -> Result<Json, String> {
        let held = hold(target, Want::Bytes, true)
            .map_err(|error| failure(&error, "open", Some(target)))?;
        // Open, it is judged once more, by where the handle is. From here on only the handle is read.
        self.admit(&held, input, target, Some(FILE_READ))?;
        let mut file = held.file;
        let meta = file
            .metadata()
            .map_err(|error| failure(&error, "fstat", None))?;
        if meta.is_dir() {
            return Err(format!("Path is a directory: {target}"));
        }
        let size = meta.len();
        let wanted = length.unwrap_or(self.max_bytes).min(self.max_bytes);
        if offset >= size {
            return Ok(chunk(&target, size, offset, &[], base64));
        }
        // UTF-8: up to 3 bytes on both sides of the request, so that neither edge splits a character.
        let (lead, extra) = if base64 { (0, 0) } else { (offset.min(3), 3) };
        let from = offset - lead;
        let span = lead
            .saturating_add(wanted)
            .saturating_add(extra)
            .min(size - from);
        let unread = |error: io::Error| failure(&error, "read", None);
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(from)).map_err(unread)?;
        file.take(span).read_to_end(&mut bytes).map_err(unread)?;
        let (start, end) = if base64 {
            (0, bytes.len())
        } else {
            let wanted = usize::try_from(wanted).unwrap_or(usize::MAX);
            text::utf8_slice(&bytes, lead as usize, wanted)
        };
        Ok(chunk(
            &target,
            size,
            from + start as u64,
            &bytes[start..end],
            base64,
        ))
    }

    /// `file_search`: the files below `input` by name, or the lines in them that match `query`, in the
    /// order the tree is read. What was not searched is reported: no result then means nothing found.
    pub fn search(
        &self,
        input: &str,
        cwd: &str,
        pattern: Option<&str>,
        query: Option<&str>,
        exact: bool,
        most: u64,
    ) -> Result<Json, String> {
        let (root, real) = self.locate(input, cwd, None)?;
        self.search_at(input, root, &real, pattern, query, exact, most)
    }
    /// What `search` answers about `root`, the path `locate` let through for `input` and found at `real`.
    #[allow(clippy::too_many_arguments)]
    fn search_at(
        &self,
        input: &str,
        root: String,
        real: &str,
        pattern: Option<&str>,
        query: Option<&str>,
        exact: bool,
        most: u64,
    ) -> Result<Json, String> {
        // An empty pattern or query is none, as in the reference.
        let pattern = pattern.filter(|pattern| !pattern.is_empty());
        let query = query.filter(|query| !query.is_empty());
        let mut hunt = Hunt {
            files: self,
            query: query.map(|query| Query::new(query, exact)).transpose()?,
            glob: pattern.map(Glob::new).transpose()?,
            most: usize::try_from(most).unwrap_or(usize::MAX),
            results: Vec::new(),
            truncated: false,
            skipped: Vec::new(),
            skipped_total: 0,
        };
        if !hunt.private(&root, Some(real)) {
            // The folder that was asked for: a link on the way to it was followed by `locate` and is
            // followed here. Open, it is judged by where the handle is: elsewhere, the call is refused.
            match enter(&root, true) {
                Ok(top) if !self.inside(&top) => return Err(self.outside(input)),
                Ok(top) => {
                    if !hunt.private(&root, top.real.as_deref()) {
                        hunt.walk(&root, &top);
                    }
                }
                Err(error) => hunt.unreadable(&root, &error),
            }
        }
        let Hunt {
            results,
            truncated,
            skipped,
            skipped_total,
            ..
        } = hunt;
        let mut noted = vec![("path", Noted::Text(&root))];
        noted.extend(pattern.map(|pattern| ("pattern", Noted::Text(pattern))));
        noted.extend(query.map(|query| ("query", Noted::Text(query))));
        noted.push(("results", Noted::Count(results.len() as u64)));
        if skipped_total > 0 {
            noted.push(("skipped", Noted::Count(skipped_total)));
        }
        self.audit(FILE_SEARCH, &noted);
        let mut fields = vec![
            ("root", Json::Str(root)),
            ("results", Json::List(results)),
            ("truncated", Json::Bool(truncated)),
        ];
        if skipped_total > 0 {
            fields.push(("skipped", Json::List(skipped)));
            fields.push(("skipped_total", Json::Num(skipped_total)));
        }
        Ok(Json::Map(fields))
    }
}

/// One value of an audit record: text is shown without credentials, a count as it is.
enum Noted<'a> {
    Text(&'a str),
    Count(u64),
}

/// One `file_search` on its way through the tree (`searchFiles` of the reference).
struct Hunt<'a> {
    files: &'a Files,
    query: Option<Query>,
    glob: Option<Glob>,
    most: usize,
    results: Vec<Json>,
    truncated: bool,
    /// What was not searched: the first of them with the reason, and how many there were.
    skipped: Vec<Json>,
    skipped_total: u64,
}

impl Hunt<'_> {
    fn full(&self) -> bool {
        self.results.len() >= self.most
    }
    fn skip(&mut self, path: &str, reason: String) {
        self.skipped_total += 1;
        if self.skipped.len() < NAMED {
            self.skipped.push(Json::Map(vec![
                ("path", Json::Str(path.to_owned())),
                ("reason", Json::Str(reason)),
            ]));
        }
    }
    /// Server configuration is neither opened nor walked into: it is reported and recorded.
    fn private(&mut self, path: &str, real: Option<&str>) -> bool {
        if !self.files.blocked(path, real) {
            return false;
        }
        self.skip(path, "protected".to_owned());
        let details = [
            ("tool", Noted::Text(FILE_SEARCH)),
            ("path", Noted::Text(path)),
        ];
        self.files.audit("protected_denied", &details);
        true
    }
    /// A directory below the one that was asked for. What was listed as a directory is opened itself: a
    /// link in its place is passed over as a link is, and a directory that is not where the walk expects
    /// it is reported as not found.
    fn visit(&mut self, dir: &str) {
        if self.full() {
            self.truncated = true;
            return;
        }
        let held = match enter(dir, false) {
            Ok(held) => held,
            Err(error) => return self.unreadable(dir, &error),
        };
        if link(&held) {
            return;
        }
        if !self.files.inside(&held) {
            return self.skip(dir, "unreadable directory (ENOENT)".to_owned());
        }
        if !self.private(dir, held.real.as_deref()) {
            self.walk(dir, &held);
        }
    }
    fn unreadable(&mut self, dir: &str, error: &io::Error) {
        let code = errno(error, "scandir").0;
        self.skip(dir, format!("unreadable directory ({code})"));
    }
    /// A file of the walk, opened itself for `want` and judged by where the handle is. `None`: it is not
    /// read, which is recorded when it is something to report.
    fn opened(&mut self, path: &str, want: Want) -> io::Result<Option<Held>> {
        let held = hold(path, want, false)?;
        // A link in its place is passed over as a link is.
        if link(&held) {
            return Ok(None);
        }
        if !self.files.inside(&held) {
            self.skip(path, "unreadable (ENOENT)".to_owned());
            return Ok(None);
        }
        if self.private(path, held.real.as_deref()) {
            return Ok(None);
        }
        let (size, most) = (held.file.metadata()?.len(), self.files.max_bytes);
        if size > most {
            self.skip(
                path,
                format!("larger than MAX_FILE_BYTES ({size} > {most} bytes)"),
            );
            return Ok(None);
        }
        Ok(Some(held))
    }
    /// The entries of the open directory `held`, which is named `dir`, one after another.
    fn walk(&mut self, dir: &str, held: &Held) {
        let entries = match scan(&held.file) {
            Ok(entries) => entries,
            Err(error) => return self.unreadable(dir, &error),
        };
        for entry in entries {
            if self.full() {
                self.truncated = true;
                return;
            }
            let path = paths::join(dir, &entry.name);
            let (_, real) = leads(held, &entry.name, &path);
            // A link is neither walked into nor read, wherever it leads.
            if self.private(&path, real.as_deref()) || entry.link {
                continue;
            }
            if entry.dir {
                if !UNSEARCHED.contains(&entry.name.as_str()) {
                    self.visit(&path);
                }
            } else if self
                .glob
                .as_ref()
                .is_none_or(|glob| glob.matches(&entry.name))
            {
                if self.query.is_none() {
                    self.results
                        .push(Json::Map(vec![("path", Json::Str(path))]));
                } else if let Err(error) = self.read(&path) {
                    let code = errno(&error, "open").0;
                    self.skip(&path, format!("unreadable ({code})"));
                }
            }
        }
    }
    /// The matching lines of one file. An error is a file that could not be read.
    fn read(&mut self, path: &str) -> io::Result<()> {
        // As in the reference, the size is asked before the file is opened for its bytes: a file that
        // is too large is reported as that, also when it may not be read.
        if self.opened(path, Want::Facts)?.is_none() {
            return Ok(());
        }
        let Some(held) = self.opened(path, Want::Bytes)? else {
            return Ok(());
        };
        let mut raw = Vec::new();
        (&held.file).read_to_end(&mut raw)?;
        // Binary data is passed over in silence, as in the reference.
        let (Some(query), Some((text, encoding))) = (&self.query, search::decode(&raw, legacy()))
        else {
            return Ok(());
        };
        for (number, line) in search::lines(&text).into_iter().enumerate() {
            if self.results.len() >= self.most {
                self.truncated = true;
                break;
            }
            let Some(index) = query.find(line) else {
                continue;
            };
            let mut found = vec![
                ("path", Json::Str(path.to_owned())),
                ("line", Json::Num(number as u64 + 1)),
                ("column", Json::Num(index as u64 + 1)),
                ("snippet", Json::Wide(search::snippet(line, index).to_vec())),
            ];
            if encoding != "utf-8" {
                found.push(("encoding", Json::Str(encoding.clone())));
            }
            self.results.push(Json::Map(found));
        }
        Ok(())
    }
}

/// The decoder for the ANSI code page of this Windows, looked up once (`legacyDecoder` of the
/// reference). The page is read from the registry itself: no program is started to ask for it.
fn legacy() -> Option<Legacy> {
    static FOUND: OnceLock<Option<Legacy>> = OnceLock::new();
    *FOUND.get_or_init(|| code_page().and_then(|page| search::legacy(&page)))
}
#[cfg(windows)]
fn code_page() -> Option<String> {
    windows_registry::LOCAL_MACHINE
        .open(r"SYSTEM\CurrentControlSet\Control\Nls\CodePage")
        .and_then(|key| key.get_string("ACP"))
        .ok()
}
#[cfg(not(windows))]
fn code_page() -> Option<String> {
    None
}

/// The answer of one read (`chunkResult` of the reference).
fn chunk(path: &str, size: u64, offset: u64, bytes: &[u8], base64: bool) -> Json {
    let count = bytes.len() as u64;
    let truncated = offset + count < size;
    let mut fields = vec![
        ("path", Json::Str(path.to_owned())),
        ("size", Json::Num(size)),
        ("offset", Json::Num(offset)),
        ("bytes_read", Json::Num(count)),
        ("truncated", Json::Bool(truncated)),
    ];
    if truncated {
        fields.push(("next_offset", Json::Num(offset + count)));
    }
    let (encoding, data) = if base64 {
        ("base64", text::base64(bytes))
    } else {
        ("utf8", String::from_utf8_lossy(bytes).into_owned())
    };
    fields.push(("encoding", Json::Str(encoding.to_owned())));
    fields.push(("data", Json::Str(data)));
    Json::Map(fields)
}

/// A file time as the reference prints it.
fn stamp(time: io::Result<SystemTime>) -> String {
    match time.map(|time| time.duration_since(UNIX_EPOCH)) {
        Ok(Ok(after)) => text::iso_time(after.as_secs() as i64, after.subsec_nanos()),
        // Before 1970: the same instant, counted from the other side.
        Ok(Err(before)) => {
            let before = before.duration();
            let carry = i64::from(before.subsec_nanos() > 0);
            text::iso_time(
                -(before.as_secs() as i64) - carry,
                (1_000_000_000 - before.subsec_nanos()) % 1_000_000_000,
            )
        }
        Err(_) => text::iso_from_ms(0),
    }
}

/// What a path is opened for.
#[derive(Clone, Copy)]
enum Want {
    /// What it is. Nothing of its content is read through such a handle.
    Facts,
    /// The entries of a directory.
    Entries,
    /// The bytes of a file, as Node opens for reading: a directory opens too, and is refused afterwards.
    Bytes,
}

/// Something that is open, and where it physically is: asked of the open handle and not of the name,
/// which may lead elsewhere a moment later. What is read after the place was judged is read from this
/// handle, so nothing can be put in its place in between. `None`: Windows does not say where it is,
/// and it counts as being outside.
struct Held {
    file: File,
    real: Option<String>,
}

/// Opens `path`. A link at its end is opened itself unless `follow`.
fn hold(path: &str, want: Want, follow: bool) -> io::Result<Held> {
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000; // A directory opens, too.
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const LIST_DIRECTORY: u32 = 0x0001;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        match want {
            Want::Facts => options.access_mode(0),
            Want::Entries => options.access_mode(LIST_DIRECTORY | SYNCHRONIZE),
            Want::Bytes => options.read(true),
        };
        let link = if follow { 0 } else { OPEN_REPARSE_POINT };
        options.custom_flags(BACKUP_SEMANTICS | link);
    }
    #[cfg(not(windows))]
    {
        let _ = (want, follow);
        options.read(true);
    }
    let file = options.open(verbatim(path))?;
    let real = handles::location(&file).ok().and_then(plain);
    Ok(Held { file, real })
}

/// A directory opened for its entries. Something else under the name answers what `scandir` of the
/// reference answers for it, also when it may not be read.
fn enter(dir: &str, follow: bool) -> io::Result<Held> {
    let is_dir = |held: &Held| {
        let facts = held.file.metadata();
        facts.is_ok_and(|meta| attributes(&meta) & DIRECTORY != 0)
    };
    match hold(dir, Want::Entries, follow) {
        Err(error) if error.raw_os_error() == Some(5) => match hold(dir, Want::Facts, follow) {
            Ok(held) if !is_dir(&held) => Err(io::Error::from_raw_os_error(267)),
            _ => Err(error),
        },
        other => other,
    }
}

/// Whether what is open is a link. What cannot be asked counts as one: it is not read.
fn link(held: &Held) -> bool {
    let facts = held.file.metadata();
    !facts.is_ok_and(|meta| attributes(&meta) & REPARSE_POINT == 0)
}

/// Where `path`, the entry `name` of the open directory `dir`, leads: `realTarget` of the reference,
/// asked of a handle of the entry. The handle is handed back for what else is asked about the entry.
fn leads(dir: &Held, name: &str, path: &str) -> (Option<Held>, Option<String>) {
    match hold(path, Want::Facts, true) {
        Ok(opened) => {
            let real = opened.real.clone();
            (Some(opened), real)
        }
        // Nothing is there any more: it would be where its directory is. A link that leads nowhere is
        // there, and where it leads is not known.
        Err(error) if absent(&error) => match hold(path, Want::Facts, false) {
            Err(error) if absent(&error) => {
                (None, dir.real.as_deref().map(|dir| paths::join(dir, name)))
            }
            _ => (None, None),
        },
        Err(_) => (None, None),
    }
}

struct Found {
    name: String,
    /// Any reparse point: listed as a link and never followed, as the reference lists it.
    link: bool,
    dir: bool,
}

/// One open directory in the order Windows returns it.
fn scan(dir: &File) -> io::Result<Vec<Found>> {
    let found = handles::entries(dir)?.into_iter().map(|entry| Found {
        name: entry.name.to_string_lossy().into_owned(),
        link: entry.attributes & REPARSE_POINT != 0,
        dir: entry.attributes & DIRECTORY != 0,
    });
    Ok(found.collect())
}

#[cfg(windows)]
fn attributes(meta: &Metadata) -> u32 {
    std::os::windows::fs::MetadataExt::file_attributes(meta)
}
#[cfg(not(windows))]
fn attributes(meta: &Metadata) -> u32 {
    let kind = meta.file_type();
    if kind.is_symlink() {
        REPARSE_POINT
    } else if kind.is_dir() {
        DIRECTORY
    } else {
        0
    }
}

/// `realTarget` of the reference: where a path physically is, following links in the part of it that
/// exists. `None` when that cannot be established, which every caller treats as a refusal.
fn real_target(target: &str, home: &str) -> Option<String> {
    let mut current = paths::resolve(&[target], home);
    let mut tail: Vec<String> = Vec::new();
    loop {
        match fs::canonicalize(verbatim(&current)) {
            Ok(real) => {
                let real = plain(real)?;
                return Some(
                    tail.iter()
                        .rev()
                        .fold(real, |path, name| paths::join(&path, name)),
                );
            }
            Err(error) if !absent(&error) => return None,
            Err(_) => {}
        }
        // Something is there but cannot be followed, for example a link whose target is gone.
        match fs::symlink_metadata(verbatim(&current)) {
            Err(error) if absent(&error) => {}
            _ => return None,
        }
        let parent = paths::parent(&current)?.to_owned();
        tail.push(paths::file_name(&current).to_owned());
        current = parent;
    }
}

/// Nothing is there (`ENOENT` of the reference).
fn absent(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(2 | 3 | 15 | 123 | 126 | 161 | 203 | 267 | 4392)
    )
}

/// A Windows error in the words of the reference: `ENOENT: no such file or directory, open 'C:\x'`.
fn failure(error: &io::Error, call: &str, path: Option<&str>) -> String {
    let (code, text) = errno(error, call);
    match path {
        Some(path) => format!("{code}: {text}, {call} '{path}'"),
        None => format!("{code}: {text}, {call}"),
    }
}

/// A Windows error as Node names it: the code and what the code says.
fn errno(error: &io::Error, call: &str) -> (&'static str, &'static str) {
    match error.raw_os_error() {
        // "The directory name is invalid": a file was asked for its entries.
        Some(267) if call == "scandir" => ("ENOTDIR", "not a directory"),
        Some(2 | 3 | 15 | 123 | 126 | 161 | 203 | 267 | 4392) => {
            ("ENOENT", "no such file or directory")
        }
        Some(5 | 1314) => ("EPERM", "operation not permitted"),
        Some(32 | 33) => ("EBUSY", "resource busy or locked"),
        Some(740 | 998 | 1920) => ("EACCES", "permission denied"),
        Some(4) => ("EMFILE", "too many open files"),
        Some(13 | 87 | 1464) => ("EINVAL", "invalid argument"),
        Some(1921) => ("ELOOP", "too many symbolic links encountered"),
        Some(111 | 206) => ("ENAMETOOLONG", "name too long"),
        Some(1) => ("EISDIR", "illegal operation on a directory"),
        Some(6) => ("EBADF", "bad file descriptor"),
        Some(8 | 14) => ("ENOMEM", "not enough memory"),
        _ => ("UNKNOWN", "unknown error"),
    }
}

/// The path as Node hands it to Windows (`toNamespacedPath`): taken literally, so a device name or a
/// trailing dot is an ordinary file name and a long path is not cut short.
fn verbatim(path: &str) -> PathBuf {
    let bytes = path.as_bytes();
    let share = path
        .strip_prefix(r"\\")
        .filter(|rest| !rest.starts_with(['?', '.']));
    if let Some(share) = share {
        PathBuf::from(format!(r"\\?\UNC\{share}"))
    } else if bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        PathBuf::from(format!(r"\\?\{path}"))
    } else {
        PathBuf::from(path)
    }
}

/// A path Windows returned, without the prefix that only says it is literal.
fn plain(path: PathBuf) -> Option<String> {
    let text = path.into_os_string().into_string().ok()?;
    Some(match text.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => match text.strip_prefix(r"\\?\") {
            Some(rest) => rest.to_owned(),
            None => text,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[cfg(windows)]
    const INSIDE: &str = "inside words\n";
    #[cfg(windows)]
    const SENTINEL: &str = "OUTSIDE-SENTINEL words";
    /// The size of every file outside: no file inside has it.
    #[cfg(windows)]
    const OTHER: usize = 4321;

    /// A root with a folder that is swapped for a junction to a folder outside of the root: what somebody
    /// who can change the tree is able to do between the moment a path is judged and the moment it is used.
    #[cfg(windows)]
    struct Swapped {
        base: String,
        root: String,
        files: Files,
    }
    #[cfg(windows)]
    impl Swapped {
        fn new(name: &str) -> Self {
            let base = std::env::temp_dir().join(format!("mcp-swap-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            for dir in ["root/flip/deep", "outside/deep", "home"] {
                fs::create_dir_all(base.join(dir)).unwrap();
            }
            let base = plain(fs::canonicalize(&base).unwrap()).unwrap();
            let root = paths::join(&base, "root");
            let home = paths::join(&base, "home");
            let files = Files::new(Workspace::new(&root, "", &[]), home, "", "", "", 1 << 20);
            let made = Self { base, root, files };
            let other = format!("{SENTINEL}{}", " ".repeat(OTHER - SENTINEL.len()));
            for (file, words) in [
                ("root/flip/inside.txt", INSIDE),
                ("root/flip/deep/inside.txt", INSIDE),
                ("outside/inside.txt", other.as_str()),
                ("outside/deep/inside.txt", other.as_str()),
                ("outside/only-outside.txt", other.as_str()),
            ] {
                fs::write(made.at(file), words).unwrap();
            }
            made
        }
        fn at(&self, rest: &str) -> String {
            paths::join(&self.base, &rest.replace('/', "\\"))
        }
        /// The folder `root\flip` goes aside and its name becomes a junction to `outside`.
        fn swap(&self) {
            fs::rename(self.at("root/flip"), self.at("root/kept")).unwrap();
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([self.at("root/flip"), self.at("outside")])
                .output()
                .unwrap();
            assert!(made.status.success(), "mklink: {made:?}");
            // The stand is real: by name, what is read now are the words outside.
            let by_name = fs::read_to_string(self.at("root/flip/inside.txt")).unwrap();
            assert!(by_name.starts_with(SENTINEL));
        }
        /// An answer as text, after a look that nothing in it comes from outside the root.
        fn told(&self, said: Result<Json, String>) -> Result<String, String> {
            let said = said.map(|json| json.pretty(&|text| text.to_owned()));
            let text = match &said {
                Ok(text) | Err(text) => text,
            };
            let outside = self.at("outside");
            let escaped = outside.replace('\\', "\\\\");
            for mark in [
                SENTINEL,
                "only-outside",
                "\"size\": 4321",
                "(4321 >",
                outside.as_str(),
                escaped.as_str(),
            ] {
                assert!(!text.contains(mark), "{mark} is in the answer: {text}");
            }
            said
        }
        fn hunt(&self, query: Option<&str>) -> Hunt<'_> {
            Hunt {
                files: &self.files,
                query: query.map(|query| Query::new(query, false).unwrap()),
                glob: None,
                most: 100,
                results: Vec::new(),
                truncated: false,
                skipped: Vec::new(),
                skipped_total: 0,
            }
        }
    }
    #[cfg(windows)]
    impl Drop for Swapped {
        fn drop(&mut self) {
            // The junction is removed by itself, never through it: what is outside stays.
            let _ = fs::remove_dir(self.at("root/flip"));
            let kept = fs::read_to_string(self.at("outside/only-outside.txt"))
                .is_ok_and(|text| text.starts_with(SENTINEL));
            let _ = fs::remove_dir_all(&self.base);
            if !std::thread::panicking() {
                assert!(kept, "the folder outside lost its content");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_file_swapped_after_it_was_judged_is_not_read() {
        let s = Swapped::new("read");
        let asked = "flip/inside.txt";
        let (target, _) = s.files.locate(asked, &s.root, Some(FILE_READ)).unwrap();
        let read = |base64| s.told(s.files.read_at(asked, &target, base64, 0, None));
        assert!(read(false).unwrap().contains("inside words"));
        s.swap();
        assert_eq!(read(false), Err(s.files.outside(asked)));
        assert_eq!(read(true), Err(s.files.outside(asked)));
    }
    #[cfg(windows)]
    #[test]
    fn a_path_swapped_after_it_was_judged_is_not_described() {
        let s = Swapped::new("stat");
        let asked = ["flip/inside.txt", "flip/deep", "flip"];
        let judged = asked.map(|asked| s.files.locate(asked, &s.root, None).unwrap().0);
        let stat = |i: usize| s.told(s.files.stat_at(asked[i], &judged[i]));
        assert!(stat(0).unwrap().contains("\"size\": 13"));
        assert!(stat(1).unwrap().contains("\"type\": \"directory\""));
        assert!(stat(2).unwrap().contains("\"type\": \"directory\""));
        s.swap();
        // The last one is a link inside the root now: what it leads to is outside and is not described.
        for i in 0..asked.len() {
            assert_eq!(stat(i), Err(s.files.outside(asked[i])), "{}", asked[i]);
        }
    }
    #[cfg(windows)]
    #[test]
    fn a_folder_swapped_after_it_was_judged_is_not_listed() {
        let s = Swapped::new("list");
        let asked = ["flip", "flip/deep"];
        let judged = asked.map(|asked| s.files.locate(asked, &s.root, None).unwrap().0);
        let list = |i: usize| s.told(s.files.list_at(asked[i], judged[i].clone(), true, 100, 0));
        let before = list(0).unwrap();
        assert!(
            before.contains("inside.txt") && before.contains("\"size\": 13"),
            "{before}"
        );
        assert!(list(1).unwrap().contains("inside.txt"));
        s.swap();
        for i in 0..asked.len() {
            assert_eq!(list(i), Err(s.files.outside(asked[i])), "{}", asked[i]);
        }
    }
    #[cfg(windows)]
    #[test]
    fn a_folder_swapped_after_it_was_judged_is_not_a_working_folder() {
        let s = Swapped::new("cwd");
        let asked = ["flip", "flip/deep"];
        let judged = asked.map(|asked| s.files.locate(asked, &s.root, Some(SET_CWD)).unwrap().0);
        let set = |i: usize| s.files.set_cwd_at(asked[i], judged[i].clone());
        assert_eq!(set(0), Ok(judged[0].clone()));
        assert_eq!(set(1), Ok(judged[1].clone()));
        s.swap();
        for i in 0..asked.len() {
            assert_eq!(set(i), Err(s.files.outside(asked[i])), "{}", asked[i]);
        }
    }
    #[cfg(windows)]
    #[test]
    fn a_folder_swapped_during_a_search_is_passed_over() {
        let s = Swapped::new("search");
        let (root, real) = s.files.locate("flip", &s.root, None).unwrap();
        let search = |query: Option<&str>| {
            s.told(
                s.files
                    .search_at("flip", root.clone(), &real, None, query, false, 100),
            )
        };
        let before = search(Some("words")).unwrap();
        assert_eq!(before.matches("inside words").count(), 2, "{before}");
        assert_eq!(search(None).unwrap().matches("inside.txt").count(), 2);
        s.swap();
        // The folder that was asked for is elsewhere now: the call is refused.
        assert_eq!(search(Some("words")), Err(s.files.outside("flip")));
        assert_eq!(search(None), Err(s.files.outside("flip")));
        // Deeper, in a walk that has begun: a folder that is a link now is passed over as a link is. A
        // folder or a file below it is not where the walk expects it, and is reported as not found.
        for query in [Some("words"), None] {
            let mut hunt = s.hunt(query);
            hunt.visit(&root);
            assert_eq!((hunt.results.len(), hunt.skipped_total), (0, 0));
            hunt.visit(&paths::join(&root, "deep"));
            hunt.read(&paths::join(&root, "inside.txt")).unwrap();
            assert!(hunt.results.is_empty());
            let skipped = s.told(Ok(Json::List(hunt.skipped))).unwrap();
            let gone = |reason: &str| skipped.matches(reason).count();
            assert_eq!(gone("\"unreadable directory (ENOENT)\""), 1, "{skipped}");
            assert_eq!(gone("\"unreadable (ENOENT)\""), 1, "{skipped}");
        }
    }

    #[test]
    fn paths_reach_windows_literally_and_come_back_plain() {
        for (path, expected) in [
            (r"C:\root\NUL", r"\\?\C:\root\NUL"),
            (r"c:\", r"\\?\c:\"),
            (r"\\server\share\x", r"\\?\UNC\server\share\x"),
            (r"\\?\C:\x", r"\\?\C:\x"),
            (r"\\.\NUL", r"\\.\NUL"),
            (r"relative\x", r"relative\x"),
        ] {
            assert_eq!(verbatim(path), PathBuf::from(expected), "{path}");
        }
        for (path, expected) in [
            (r"\\?\C:\root\a.txt", r"C:\root\a.txt"),
            (r"\\?\UNC\server\share\x", r"\\server\share\x"),
            (r"C:\root", r"C:\root"),
        ] {
            assert_eq!(
                plain(PathBuf::from(path)).as_deref(),
                Some(expected),
                "{path}"
            );
        }
    }
    #[test]
    fn windows_errors_read_like_the_reference() {
        let said = |code: i32, call: &str| {
            failure(&io::Error::from_raw_os_error(code), call, Some(r"C:\x"))
        };
        assert_eq!(
            said(2, "lstat"),
            r"ENOENT: no such file or directory, lstat 'C:\x'"
        );
        assert_eq!(
            said(123, "open"),
            r"ENOENT: no such file or directory, open 'C:\x'"
        );
        assert_eq!(
            said(267, "scandir"),
            r"ENOTDIR: not a directory, scandir 'C:\x'"
        );
        assert_eq!(
            said(267, "lstat"),
            r"ENOENT: no such file or directory, lstat 'C:\x'"
        );
        assert_eq!(
            said(5, "open"),
            r"EPERM: operation not permitted, open 'C:\x'"
        );
        assert_eq!(
            said(32, "open"),
            r"EBUSY: resource busy or locked, open 'C:\x'"
        );
        assert_eq!(said(99_999, "open"), r"UNKNOWN: unknown error, open 'C:\x'");
        let closed = io::Error::from_raw_os_error(6);
        assert_eq!(
            failure(&closed, "read", None),
            "EBADF: bad file descriptor, read"
        );
        assert!(
            absent(&io::Error::from_raw_os_error(3)) && !absent(&io::Error::from_raw_os_error(5))
        );
    }
    #[test]
    fn file_times_keep_their_instant_on_both_sides_of_1970() {
        let after = UNIX_EPOCH + Duration::from_millis(1_500);
        assert_eq!(stamp(Ok(after)), "1970-01-01T00:00:01.500Z");
        let before = UNIX_EPOCH - Duration::from_millis(1_500);
        assert_eq!(stamp(Ok(before)), "1969-12-31T23:59:58.500Z");
        assert_eq!(
            stamp(Ok(UNIX_EPOCH - Duration::from_secs(2))),
            "1969-12-31T23:59:58.000Z"
        );
    }
    #[test]
    fn a_chunk_reports_where_the_next_one_starts_only_when_there_is_one() {
        let show = |json: Json| json.pretty(&|text| text.to_owned());
        assert_eq!(
            show(chunk("p", 5, 1, b"ab", false)),
            "{\n  \"path\": \"p\",\n  \"size\": 5,\n  \"offset\": 1,\n  \"bytes_read\": 2,\n  \"truncated\": true,\n  \"next_offset\": 3,\n  \"encoding\": \"utf8\",\n  \"data\": \"ab\"\n}"
        );
        assert_eq!(
            show(chunk("p", 3, 1, &[0xff, 0x80], true)),
            "{\n  \"path\": \"p\",\n  \"size\": 3,\n  \"offset\": 1,\n  \"bytes_read\": 2,\n  \"truncated\": false,\n  \"encoding\": \"base64\",\n  \"data\": \"/4A=\"\n}"
        );
    }
}
