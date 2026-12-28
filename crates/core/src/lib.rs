//! Domain rules without network, process, environment or filesystem access.
#![forbid(unsafe_code)]

pub mod command;
pub mod grant;
pub mod json;
pub mod paths;
mod pattern;
pub mod protect;
pub mod route;
pub mod search;
pub mod spend;
pub mod swarm;
pub mod text;

pub const SERVER_NAME: &str = "notion-terminal-files";
pub const GET_CWD: &str = "workspace_get_cwd";
pub const SET_CWD: &str = "workspace_set_cwd";
pub const FILE_READ: &str = "file_read";
pub const FILE_WRITE: &str = "file_write";
pub const FILE_REPLACE: &str = "file_replace";
pub const FILE_SEARCH: &str = "file_search";
pub const FILE_LIST: &str = "file_list";
pub const FILE_STAT: &str = "file_stat";
pub const FILE_MKDIR: &str = "file_mkdir";
pub const FILE_MOVE: &str = "file_move";
pub const FILE_DELETE: &str = "file_delete";
pub const TERMINAL_EXECUTE: &str = "terminal_execute";
/// Tools that have a Rust handler, in the order the TS server registers them. Nothing else is advertised.
pub const NATIVE_TOOLS: [&str; 12] = [
    TERMINAL_EXECUTE,
    FILE_READ,
    FILE_WRITE,
    FILE_REPLACE,
    FILE_SEARCH,
    FILE_LIST,
    FILE_STAT,
    FILE_MKDIR,
    FILE_MOVE,
    FILE_DELETE,
    GET_CWD,
    SET_CWD,
];
pub const REDACTED: &str = "[REDACTED]";

pub struct Workspace {
    root: String,
    disabled: Vec<String>,
    secrets: Vec<String>,
}

impl Workspace {
    /// The caller validated this path. Preserve its spelling as the TS reference does.
    /// Every working directory starts as this root; who shares one is decided by the server.
    pub fn new(root: &str, disabled: &str, secrets: &[&str]) -> Self {
        let disabled = disabled
            .split(|c: char| c == ';' || c == ',' || text::js_space(c))
            .filter(|name| !name.is_empty())
            .map(str::to_lowercase)
            .collect();
        let units = |text: &str| text.encode_utf16().count();
        let mut secrets: Vec<String> = secrets
            .iter()
            .filter(|secret| units(secret) >= 8)
            .map(|secret| (*secret).to_owned())
            .collect();
        secrets.sort_unstable_by(|l, r| units(r).cmp(&units(l)).then_with(|| l.cmp(r)));
        secrets.dedup();
        Self {
            root: root.to_owned(),
            disabled,
            secrets,
        }
    }
    pub fn root(&self) -> &str {
        &self.root
    }
    /// The fixed name of a tool this server offers: it has a handler and the owner did not switch it off.
    pub fn tool(&self, name: &str) -> Option<&'static str> {
        NATIVE_TOOLS
            .iter()
            .copied()
            .find(|tool| *tool == name && !self.disabled.iter().any(|off| off.as_str() == *tool))
    }
    /// Whether the owner left a tool on (`DISABLED_TOOLS`), for a tool outside the native catalog.
    pub fn enabled(&self, name: &str) -> bool {
        !self.disabled.iter().any(|off| off.as_str() == name)
    }
    /// Configured credential values that may not leave the server, longest first.
    pub fn secrets(&self) -> &[String] {
        &self.secrets
    }
    /// Tool results are not logs: replace whole configured values only, never rewrite text by pattern.
    pub fn mask(&self, text: &str) -> String {
        self.secrets.iter().fold(text.to_owned(), |out, secret| {
            out.replace(secret.as_str(), REDACTED)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_names_use_the_existing_delimiters_not_substrings() {
        let off = Workspace::new("fixture", "other;\n WORKSPACE_GET_CWD,file_read", &[]);
        assert_eq!(off.tool(GET_CWD), None);
        assert_eq!(off.tool(FILE_READ), None);
        assert_eq!(off.tool(FILE_STAT), Some(FILE_STAT));
        assert_eq!(off.tool(SET_CWD), Some(SET_CWD));
        let w = Workspace::new("fixture", "workspace_get_cwd_extra", &[]);
        assert_eq!(w.tool(GET_CWD), Some(GET_CWD));
        assert_eq!(w.tool("absent"), None);
        // A tool the Rust server has no handler for yet is not offered.
        assert_eq!(w.tool("browser_open"), None);
        assert_eq!(w.tool(TERMINAL_EXECUTE), Some(TERMINAL_EXECUTE));
    }
    #[test]
    fn output_preserves_ordinary_text_but_not_whole_credential_values() {
        let w = Workspace::new(
            "C:/тест/fixture-secret-long/token/abc",
            "",
            &["fixture-secret", "fixture-secret-long", "abc"],
        );
        assert_eq!(w.root(), "C:/тест/fixture-secret-long/token/abc");
        assert_eq!(w.mask(w.root()), "C:/тест/[REDACTED]/token/abc");
        assert_eq!(
            w.mask("token = \"abc\"; password"),
            "token = \"abc\"; password"
        );
    }
}
