//! `file_search`: the files below a folder by name, or the lines in them that match, with what was
//! not searched reported.
use super::{
    Files,
    audit::Noted,
    error::{Refusal, errno},
    held::{Found, Held, Want, enter, hold, leads, link, scan},
};
use mcp_terminal_core::{
    FILE_SEARCH,
    json::Json,
    paths,
    search::{self, Glob, Legacy, Query},
};
use std::{
    io::{self, Read},
    sync::OnceLock,
    vec,
};

/// A search does not descend into these.
const UNSEARCHED: [&str; 3] = ["node_modules", ".git", "dist"];
/// How many unsearched paths one answer names. All of them are counted.
const NAMED: usize = 50;

impl Files {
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
    ) -> Result<Json, Refusal> {
        let (root, real) = self.locate(input, cwd, None)?;
        self.search_at(input, root, &real, pattern, query, exact, most)
    }
    /// What `search` answers about `root`, the path `locate` let through for `input` and found at `real`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn search_at(
        &self,
        input: &str,
        root: String,
        real: &str,
        pattern: Option<&str>,
        query: Option<&str>,
        exact: bool,
        most: u64,
    ) -> Result<Json, Refusal> {
        // An empty pattern or query is none, as in the reference.
        let pattern = pattern.filter(|pattern| !pattern.is_empty());
        let query = query.filter(|query| !query.is_empty());
        let mut hunt = Hunt {
            files: self,
            query: query
                .map(|query| Query::new(query, exact))
                .transpose()
                .map_err(Refusal::Invalid)?,
            glob: pattern
                .map(Glob::new)
                .transpose()
                .map_err(Refusal::Invalid)?,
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

/// One `file_search` on its way through the tree (`searchFiles` of the reference).
pub(super) struct Hunt<'a> {
    pub(super) files: &'a Files,
    pub(super) query: Option<Query>,
    pub(super) glob: Option<Glob>,
    pub(super) most: usize,
    pub(super) results: Vec<Json>,
    pub(super) truncated: bool,
    /// What was not searched: the first of them with the reason, and how many there were.
    pub(super) skipped: Vec<Json>,
    pub(super) skipped_total: u64,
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
    /// it is reported as not found. `None`: it is not walked into.
    fn entered(&mut self, dir: &str) -> Option<Held> {
        let held = match enter(dir, false) {
            Ok(held) => held,
            Err(error) => {
                self.unreadable(dir, &error);
                return None;
            }
        };
        if link(&held) {
            return None;
        }
        if !self.files.inside(&held) {
            self.skip(dir, "unreadable directory (ENOENT)".to_owned());
            return None;
        }
        (!self.private(dir, held.real.as_deref())).then_some(held)
    }
    /// The tree below the directory `dir`, which is opened as `entered` opens one: what the tests of a
    /// swapped directory start a walk with.
    #[cfg(test)]
    pub(super) fn visit(&mut self, dir: &str) {
        if self.full() {
            self.truncated = true;
        } else if let Some(held) = self.entered(dir) {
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
    /// The tree below the open directory `held`, which is named `dir`: depth first in directory order,
    /// like the recursion of the reference. The directories on the way down are kept in a list and not
    /// on the call stack, so a tree may be as deep as its paths allow.
    pub(super) fn walk(&mut self, dir: &str, held: &Held) {
        let top = match scan(&held.file) {
            Ok(entries) => entries,
            Err(error) => return self.unreadable(dir, &error),
        };
        // A level: its name, its handle (the first one is the caller's) and what is left of it.
        let mut levels: Vec<(String, Option<Held>, vec::IntoIter<Found>)> =
            vec![(dir.to_owned(), None, top.into_iter())];
        while let Some((dir, own, rest)) = levels.last_mut() {
            let Some(entry) = rest.next() else {
                levels.pop();
                continue;
            };
            if self.full() {
                self.truncated = true;
                return;
            }
            let path = paths::join(dir, &entry.name);
            let (_, real) = leads(own.as_ref().unwrap_or(held), &entry.name, &path);
            // A link is neither walked into nor read, wherever it leads.
            if self.private(&path, real.as_deref()) || entry.link {
                continue;
            }
            if entry.dir {
                if UNSEARCHED.contains(&entry.name.as_str()) {
                    continue;
                }
                let Some(below) = self.entered(&path) else {
                    continue;
                };
                match scan(&below.file) {
                    Ok(entries) => levels.push((path, Some(below), entries.into_iter())),
                    Err(error) => self.unreadable(&path, &error),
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
    pub(super) fn read(&mut self, path: &str) -> io::Result<()> {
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
