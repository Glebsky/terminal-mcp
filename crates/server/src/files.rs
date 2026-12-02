//! The read-only file tools on the real disk: where a path leads, whether it may be read, and the
//! answers of `file_stat`, `file_list`, `file_read` and `file_search` with the fields and wording of
//! the TS reference.
use mcp_terminal_core::{
    FILE_READ, FILE_SEARCH, SET_CWD, Workspace,
    json::Json,
    paths,
    protect::{self, Protected},
    search::{self, Glob, Legacy, Query},
    text,
};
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
        let outside = || {
            format!(
                "Access denied: path \"{input}\" is outside sandbox directory ({root}). Set FULL_ACCESS=true to permit arbitrary paths."
            )
        };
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
            let details = [("tool", Noted::Text(tool)), ("path", Noted::Text(&target))];
            self.audit("protected_denied", &details);
            return Err(format!(
                "Access denied: \"{target}\" is protected server configuration"
            ));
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
        let (target, real) = self.locate(input, cwd, None)?;
        let own = fs::symlink_metadata(verbatim(&target))
            .map_err(|error| failure(&error, "lstat", Some(&target)))?;
        let mut fields = vec![("path", Json::Str(target.clone()))];
        if self.blocked(&target, Some(&real)) {
            fields.push(("protected", Json::Bool(true)));
        }
        let kind = |meta: &Metadata| if meta.is_dir() { "directory" } else { "file" };
        // A link is described by what it leads to, as `stat` after `lstat` does in the reference.
        let led = own
            .file_type()
            .is_symlink()
            .then(|| fs::metadata(verbatim(&target)).ok());
        match &led {
            None => fields.push(("type", Json::Str(kind(&own).to_owned()))),
            Some(to) => {
                fields.push(("type", Json::Str("symlink".to_owned())));
                let target_type = to.as_ref().map_or("missing", kind);
                fields.push(("target_type", Json::Str(target_type.to_owned())));
                if let Some(name) = fs::read_link(verbatim(&target)).ok().and_then(plain) {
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
        match fs::metadata(verbatim(&target)) {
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
        let (root, real) = self.locate(input, cwd, None)?;
        let mut entries: Vec<Json> = Vec::new();
        let (mut truncated, mut seen) = (false, 0u64);
        // Depth first in directory order, like the recursion of the reference. A directory is read in
        // full when it is entered, so one that cannot be read fails the call at the same point.
        let mut levels = vec![(root.clone(), listed(&root)?.into_iter())];
        while let Some((dir, rest)) = levels.last_mut() {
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
                if kind == "file"
                    && let Ok(meta) = fs::metadata(verbatim(&path))
                {
                    item.push(("size", Json::Num(meta.len())));
                }
                if self.blocked(&path, real_target(&path, &self.home).as_deref()) {
                    item.push(("protected", Json::Bool(true)));
                }
                entries.push(Json::Map(item));
            }
            seen += 1;
            // A link to a directory is reported, never followed.
            if recursive && kind == "directory" && !SKIPPED.contains(&found.name.as_str()) {
                let inner = listed(&path)?;
                levels.push((path, inner.into_iter()));
            }
        }
        let mut fields = vec![("root", Json::Str(root.clone()))];
        if self.blocked(&root, Some(&real)) {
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
        let mut file = open(&target).map_err(|error| failure(&error, "open", Some(&target)))?;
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
        if !hunt.private(&root, Some(real.as_str())) {
            hunt.visit(&root);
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
    fn visit(&mut self, dir: &str) {
        if self.full() {
            self.truncated = true;
            return;
        }
        let entries = match scan(dir) {
            Ok(entries) => entries,
            Err(error) => {
                let code = errno(&error, "scandir").0;
                self.skip(dir, format!("unreadable directory ({code})"));
                return;
            }
        };
        for entry in entries {
            if self.full() {
                self.truncated = true;
                return;
            }
            let path = paths::join(dir, &entry.name);
            let real = real_target(&path, &self.files.home);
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
        let (size, most) = (fs::metadata(verbatim(path))?.len(), self.files.max_bytes);
        if size > most {
            self.skip(
                path,
                format!("larger than MAX_FILE_BYTES ({size} > {most} bytes)"),
            );
            return Ok(());
        }
        let raw = fs::read(verbatim(path))?;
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

/// Open for reading as Node does: a directory opens too, and is refused by name afterwards.
fn open(path: &str) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0200_0000); // FILE_FLAG_BACKUP_SEMANTICS
    }
    options.open(verbatim(path))
}

struct Found {
    name: String,
    /// Any reparse point: listed as a link and never followed, as the reference lists it.
    link: bool,
    dir: bool,
}

/// One directory in the order Windows returns it.
fn scan(dir: &str) -> io::Result<Vec<Found>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(verbatim(dir))? {
        let entry = entry?;
        let attributes = attributes(&entry.metadata()?);
        found.push(Found {
            name: entry.file_name().to_string_lossy().into_owned(),
            link: attributes & REPARSE_POINT != 0,
            dir: attributes & DIRECTORY != 0,
        });
    }
    Ok(found)
}

/// The same for `file_list`, where a directory that cannot be read fails the call.
fn listed(dir: &str) -> Result<Vec<Found>, String> {
    scan(dir).map_err(|error| failure(&error, "scandir", Some(dir)))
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
