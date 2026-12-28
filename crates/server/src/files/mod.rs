//! The file tools on the real disk: where a path leads, whether it may be used, and the answers of
//! the tools with the fields and wording of the TS reference.
//!
//! A path is judged twice. First by its name, as the reference judges it (`locate`): nothing outside
//! FILES_ROOT is opened. Then, once it is open, by where the open handle is (`Held`): a name can be
//! made to lead elsewhere between the two, a handle cannot, and after the second judgment only the
//! handle is read. This is stricter than the reference, which works by name throughout.
//!
//! `resolve` judges a path, `held` opens it and says where it is, `error` words a refusal and `audit`
//! leaves the trace for the owner. Each of `stat`, `list`, `read` and `search` answers one tool, and
//! `write` and `tree` answer the tools that change files.
pub(crate) mod audit;
pub mod history;
pub use audit::Noted;
mod error;
mod held;
mod list;
mod queue;
mod read;
mod resolve;
mod search;
mod stat;
#[cfg(test)]
mod tests;
mod tree;
mod write;

use held::{plain, verbatim};
pub use history::History;
use mcp_terminal_core::{
    Workspace, paths,
    protect::{self, Protected},
    text,
};
use queue::Queues;
use resolve::real_target;
use std::fs;

/// SPEC-016: the copy of one file, only with `TOOLS_V2=on`.
/// SPEC-016, second slice: one image file as MCP image content.
pub const READ_IMAGE: &str = "read_image";
pub const FILE_COPY: &str = "file_copy";

/// SPEC-016 FR-3: the SHA-256 of every byte of an open file, as 64 lowercase hex digits.
pub(super) fn fingerprint(file: &mut fs::File) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

/// The fingerprint of bytes already read.
pub(super) fn fingerprint_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Files {
    workspace: Workspace,
    /// Where the server was started: relative settings resolve from it and its `.env` files are private.
    home: String,
    real_root: String,
    protected: Protected,
    max_bytes: u64,
    /// `FULL_ACCESS=true`: paths are not held to FILES_ROOT; server configuration stays closed (FR-8).
    full_access: bool,
    audit_file: Option<String>,
    /// Who waits for which path: the tools that change files take turns on a path.
    queues: Queues,
    /// SPEC-014: what the tools changed, while `HISTORY=on`.
    history: History,
    /// SPEC-016: `TOOLS_V2=on`: `file_copy`, fingerprints and series of edits.
    v2: bool,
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
            full_access: false,
            audit_file,
            queues: Queues::default(),
            history: History::off(),
            v2: false,
        }
    }
    /// The same tools keeping their history in `history` (SPEC-014).
    pub fn with_history(mut self, history: History) -> Self {
        self.history = history;
        self
    }
    /// The same tools with `TOOLS_V2` as the owner set it (SPEC-016).
    pub fn with_tools_v2(mut self, on: bool) -> Self {
        self.v2 = on;
        self
    }
    pub fn v2(&self) -> bool {
        self.v2
    }
    /// The same tools with `FULL_ACCESS` as the owner set it.
    pub fn with_full_access(mut self, on: bool) -> Self {
        self.full_access = on;
        self
    }
    /// `FULL_ACCESS`, which the browser tools also follow.
    pub fn full_access(&self) -> bool {
        self.full_access
    }
    /// The start line of the reference that tells the mode of the file tools.
    pub fn mode_line(&self) -> String {
        if self.full_access {
            "Filesystem mode: FULL HOST ACCESS (UNRESTRICTED)".to_owned()
        } else {
            format!("Filesystem mode: restricted to {}", self.workspace.root())
        }
    }
    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }
    /// Whether `path` is `folder` or is below it, as two names are compared.
    pub fn within(&self, folder: &str, path: &str) -> bool {
        paths::is_inside(folder, path, &self.home)
    }
    /// The most one `file_read` returns (`MAX_FILE_BYTES`).
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }
}
