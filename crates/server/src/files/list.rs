//! `file_list`: one page of a directory, or of the tree below it, read through open handles.
use super::{
    Files,
    error::{Refusal, failure},
    held::{Found, Held, enter, leads, scan},
};
use mcp_terminal_core::{json::Json, paths};
use std::io;

/// A recursive listing never descends into these directories.
const SKIPPED: [&str; 2] = ["node_modules", ".git"];

impl Files {
    /// One directory of a listing: open, judged by where the handle is, and read through the handle.
    fn level(&self, input: &str, dir: &str) -> Result<(Held, Vec<Found>), Refusal> {
        let scandir = |error: io::Error| failure(&error, "scandir", Some(dir));
        let held = enter(dir, true).map_err(scandir)?;
        if !self.inside(&held) {
            return Err(self.outside(input));
        }
        let found = scan(&held.file).map_err(scandir)?;
        Ok((held, found))
    }
    /// `file_list`: one page of a directory, or of the tree below it, starting `offset` entries in.
    pub fn list(
        &self,
        input: &str,
        cwd: &str,
        recursive: bool,
        max: u64,
        offset: u64,
    ) -> Result<Json, Refusal> {
        let (root, _) = self.locate(input, cwd, None)?;
        self.list_at(input, root, recursive, max, offset)
    }
    /// What `list` answers about `root`, the path `locate` let through for `input`.
    pub(super) fn list_at(
        &self,
        input: &str,
        root: String,
        recursive: bool,
        max: u64,
        offset: u64,
    ) -> Result<Json, Refusal> {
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
}
