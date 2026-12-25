//! Where a path leads and whether it may be used. The name is judged as the reference judges it, and
//! what is open is judged again by where its handle is.
use super::{
    Files,
    audit::Noted,
    error::{Refusal, absent},
    held::{Held, Want, hold, plain, verbatim},
};
use mcp_terminal_core::{SET_CWD, TERMINAL_EXECUTE, paths, text};
use std::fs;

impl Files {
    /// Server configuration. `real` is where `target` physically is, when that is known.
    pub(super) fn blocked(&self, target: &str, real: Option<&str>) -> bool {
        let named = paths::policy_key(target, &self.home);
        let real = real.map(|real| paths::policy_key(real, &self.home));
        self.protected.blocked(&named, real.as_deref())
    }
    /// The refusal for a path that is, or leads, outside FILES_ROOT.
    pub(super) fn outside(&self, input: &str) -> Refusal {
        Refusal::Outside {
            input: input.to_owned(),
            root: self.workspace.root().to_owned(),
        }
    }
    /// The refusal, recorded for the owner, for a tool that wants the content of server configuration.
    pub(super) fn denied(&self, tool: &str, target: &str) -> Refusal {
        let details = [("tool", Noted::Text(tool)), ("path", Noted::Text(target))];
        self.audit("protected_denied", &details);
        Refusal::Protected(target.to_owned())
    }
    /// Whether what is open is physically inside FILES_ROOT. Nothing else is read, listed or described.
    pub(super) fn inside(&self, held: &Held) -> bool {
        let real = held.real.as_deref();
        self.full_access
            || real.is_some_and(|real| paths::is_inside(&self.real_root, real, &self.home))
    }
    /// The last word on `target`, which `locate` let through by its name for `input`: now it is open,
    /// and it is judged by where the open handle is. `reader` is as for `locate`.
    pub(super) fn admit(
        &self,
        held: &Held,
        input: &str,
        target: &str,
        reader: Option<&str>,
    ) -> Result<(), Refusal> {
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
    /// The path a caller means (`resolveTarget` of the reference) and where it physically is. Refused
    /// when either lies outside FILES_ROOT. `reader` names a tool that wants the content: that is also
    /// refused, and recorded, for server configuration. `cwd` is the working directory of the caller.
    pub(super) fn locate(
        &self,
        input: &str,
        cwd: &str,
        reader: Option<&str>,
    ) -> Result<(String, String), Refusal> {
        self.judge(input, self.named(input, cwd, true), reader, false)
    }
    /// The path a tool that changes files means, and where it physically is. A name is counted from
    /// the working directory and from nowhere else, so the same call always changes the same place.
    /// Server configuration is refused and recorded. With `tree`, so is a folder that holds any: for
    /// a tool that takes a folder with all that is in it.
    pub(super) fn place(
        &self,
        input: &str,
        cwd: &str,
        tool: &str,
        tree: bool,
    ) -> Result<(String, String), Refusal> {
        self.judge(input, self.named(input, cwd, false), Some(tool), tree)
    }
    /// The path `input` names for a caller that works in `cwd`. `reading`: a name that is missing in
    /// the working directory but exists under the root means the root.
    fn named(&self, input: &str, cwd: &str, reading: bool) -> String {
        let named = input.trim_matches(text::js_space);
        // "/C:/dir" is how some clients spell "C:/dir".
        let mut lead = named.chars();
        let slashed = matches!(lead.next(), Some('/' | '\\'))
            && lead.next().is_some_and(|c| c.is_ascii_alphabetic())
            && lead.next() == Some(':');
        let named = if slashed { &named[1..] } else { named };
        if named.is_empty() {
            return cwd.to_owned();
        }
        if paths::is_absolute(named) {
            return paths::resolve(&[named], &self.home);
        }
        let here = paths::resolve(&[cwd, named], &self.home);
        if !reading {
            return here;
        }
        // Like the reference, this asks only whether the two names exist.
        let there = paths::resolve(&[self.workspace.root(), named], &self.home);
        let exists = |path: &str| fs::metadata(verbatim(path)).is_ok();
        if here != there && !exists(&here) && exists(&there) {
            there
        } else {
            here
        }
    }
    /// Whether `target`, which was asked for as `input`, may be used: by its name and by where it
    /// physically is. `tool` is as `reader` for `locate`, `tree` as for `place`.
    fn judge(
        &self,
        input: &str,
        target: String,
        tool: Option<&str>,
        tree: bool,
    ) -> Result<(String, String), Refusal> {
        let outside = || self.outside(input);
        let real = if self.full_access {
            // `enforceSandbox` is skipped; where the path physically is still counts for protection.
            real_target(&target, &self.home).unwrap_or_else(|| target.clone())
        } else {
            // Nothing outside the root is opened or described: the name is judged first.
            if !paths::is_inside(self.workspace.root(), &target, &self.home) {
                return Err(outside());
            }
            real_target(&target, &self.home)
                .filter(|real| paths::is_inside(&self.real_root, real, &self.home))
                .ok_or_else(&outside)?
        };
        if let Some(tool) = tool
            && (self.blocked(&target, Some(&real)) || (tree && self.holds(&target, &real)))
        {
            return Err(self.denied(tool, &target));
        }
        Ok((target, real))
    }
    /// Whether the folder `target`, which physically is `real`, holds server configuration.
    pub(super) fn holds(&self, target: &str, real: &str) -> bool {
        let named = paths::policy_key(target, &self.home);
        let real = paths::policy_key(real, &self.home);
        self.protected.holds(&named, &real)
    }

    /// The folder a `terminal_execute` call runs in: `input` as `resolveTarget` of the reference
    /// judges it for this tool, and then a directory that exists, in the words of the reference.
    pub fn terminal_cwd(&self, input: &str, cwd: &str) -> Result<String, String> {
        let (target, _) = self
            .locate(input, cwd, Some(TERMINAL_EXECUTE))
            .map_err(|refusal| refusal.to_string())?;
        match fs::metadata(verbatim(&target)) {
            Ok(found) if found.is_dir() => Ok(target),
            _ => Err(format!(
                "Working directory does not exist or is not a directory: {target}"
            )),
        }
    }
    /// A `file:` page for a browser tool: `resolveTarget(path, { tool })` of the reference.
    /// Where `browser_screenshot` writes: like `file_write`, from the session directory.
    pub fn browser_target(&self, path: &str, cwd: &str, tool: &str) -> Result<String, String> {
        self.place(path, cwd, tool, false)
            .map(|(target, _)| target)
            .map_err(|e| e.to_string())
    }
    pub fn browser_file(&self, path: &str, tool: &str) -> Result<String, String> {
        self.locate(path, self.workspace.root(), Some(tool))
            .map(|(target, _)| target)
            .map_err(|refusal| refusal.to_string())
    }
    /// `workspace_set_cwd`: the directory `input` names, spelled as it resolves. It is a place to work
    /// in, so server configuration is refused, and recorded, as for a read.
    pub fn set_cwd(&self, input: &str, cwd: &str) -> Result<String, Refusal> {
        let (target, _) = self.locate(input, cwd, Some(SET_CWD))?;
        self.set_cwd_at(input, target)
    }
    /// What `set_cwd` answers about `target`, the path `locate` let through for `input`.
    pub(super) fn set_cwd_at(&self, input: &str, target: String) -> Result<String, Refusal> {
        let Ok(held) = hold(&target, Want::Facts, true) else {
            return Err(Refusal::NoDirectory(target));
        };
        self.admit(&held, input, &target, Some(SET_CWD))?;
        match held.file.metadata() {
            Err(_) => Err(Refusal::NoDirectory(target)),
            Ok(found) if !found.is_dir() => Err(Refusal::NotDirectory(target)),
            Ok(_) => Ok(target),
        }
    }
}

/// `realTarget` of the reference: where a path physically is, following links in the part of it that
/// exists. `None` when that cannot be established, which every caller treats as a refusal.
pub(super) fn real_target(target: &str, home: &str) -> Option<String> {
    let mut current = paths::resolve(&[target], home);
    let mut tail: Vec<String> = Vec::new();
    // A file that another call is replacing at this moment (its old self is pending delete) cannot
    // be opened for a moment: the same name is asked again for half a second at most before it counts.
    // On a loaded runner the moment lasted longer than the 10 ms this once allowed.
    let mut tries = 0;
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
            Err(error) if !absent(&error) && tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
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
