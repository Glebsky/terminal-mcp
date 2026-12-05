//! SPEC-010 self-protection: which paths are server configuration, and what an audit line may show.
use crate::{
    REDACTED,
    paths::{first_below, is_inside},
    text::js_space,
};

/// `.env` and `.env.*` except the sample file, compared as Windows compares names.
pub fn env_name(name: &str) -> bool {
    let name = name.to_lowercase();
    name == ".env" || (name.starts_with(".env.") && name != ".env.example")
}

/// The files and folders that belong to the server, as policy keys (see `paths::policy_key`).
pub struct Protected {
    cwd: String,
    roots: Vec<String>,
    directories: Vec<String>,
}

impl Protected {
    /// `roots` are protected with everything below them; in `directories` only the `.env` files are.
    pub fn new(cwd: &str, roots: Vec<String>, directories: Vec<String>) -> Self {
        Self {
            cwd: cwd.to_owned(),
            roots,
            directories,
        }
    }
    fn reserved(&self, key: &str) -> bool {
        self.roots
            .iter()
            .any(|root| is_inside(root, key, &self.cwd))
            || self.directories.iter().any(|dir| {
                is_inside(dir, key, &self.cwd) && env_name(&first_below(dir, key, &self.cwd))
            })
    }
    /// `named` is the key of the path as the caller spelled it, `real` the key of where it physically is.
    /// A path whose physical location cannot be established counts as protected.
    pub fn blocked(&self, named: &str, real: Option<&str>) -> bool {
        real.is_none_or(|real| self.reserved(named) || (real != named && self.reserved(real)))
    }
    /// Whether a folder holds a protected path: what a move or a removal of the folder would take
    /// along. `named` and `real` are the keys of the folder as it is spelled and where it is.
    pub fn holds(&self, named: &str, real: &str) -> bool {
        self.roots
            .iter()
            .any(|root| is_inside(named, root, &self.cwd) || is_inside(real, root, &self.cwd))
    }
}

/// What the audit trail may show of a value (`redact` of the reference): no configured credential, with
/// or without the white space around it, and nothing that follows a credential-like label.
pub fn scrub(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for secret in secrets {
        out = out.replace(secret.as_str(), REDACTED);
        let bare = secret.trim_matches(js_space);
        if bare != secret && bare.encode_utf16().count() >= 8 {
            out = out.replace(bare, REDACTED);
        }
    }
    for label in [bearer as Label, api_key, credential] {
        out = sweep(&out, label);
    }
    out
}

/// Where the value after a label starts and ends, when the label begins at `at`.
type Label = fn(&[char], usize) -> Option<(usize, usize)>;

/// One global replace of the reference: keep the label, put the marker in place of the value after it.
fn sweep(text: &str, label: Label) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        match label(&chars, at) {
            Some((value, end)) => {
                out.extend(&chars[at..value]);
                out.push_str(REDACTED);
                at = end;
            }
            None => {
                out.push(chars[at]);
                at += 1;
            }
        }
    }
    out
}
fn word(text: &[char], at: usize, word: &str) -> Option<usize> {
    let end = at + word.len();
    let same = end <= text.len()
        && text[at..end]
            .iter()
            .zip(word.chars())
            .all(|(have, want)| have.eq_ignore_ascii_case(&want));
    same.then_some(end)
}
fn spaces(text: &[char], mut at: usize) -> usize {
    while at < text.len() && js_space(text[at]) {
        at += 1;
    }
    at
}
fn quote(text: &[char], at: usize) -> usize {
    if at < text.len() && matches!(text[at], '"' | '\'') {
        at + 1
    } else {
        at
    }
}
fn sign(text: &[char], at: usize) -> Option<usize> {
    (at < text.len() && matches!(text[at], ':' | '=')).then_some(at + 1)
}
fn value(text: &[char], at: usize, stops: &[char]) -> Option<(usize, usize)> {
    let mut end = at;
    while end < text.len() && !js_space(text[end]) && !stops.contains(&text[end]) {
        end += 1;
    }
    (end > at).then_some((at, end))
}
// /(authorization\s*[:=]\s*["']?bearer\s+)[^\s"']+/gi
fn bearer(text: &[char], at: usize) -> Option<(usize, usize)> {
    let at = sign(text, spaces(text, word(text, at, "authorization")?))?;
    let at = word(text, quote(text, spaces(text, at)), "bearer")?;
    let gap = spaces(text, at);
    if gap == at {
        return None;
    }
    value(text, gap, &['"', '\''])
}
// /(x-api-key\s*[:=]\s*["']?)[^\s"']+/gi
fn api_key(text: &[char], at: usize) -> Option<(usize, usize)> {
    let at = sign(text, spaces(text, word(text, at, "x-api-key")?))?;
    value(text, quote(text, spaces(text, at)), &['"', '\''])
}
// /((?:api[_-]?key|authtoken|access[_-]?token|token|secret|password|passwd|pwd)["']?\s*[:=]\s*["']?)[^\s"';&|,]+/gi
fn credential(text: &[char], at: usize) -> Option<(usize, usize)> {
    let dash = |at: usize| {
        if at < text.len() && matches!(text[at], '_' | '-') {
            at + 1
        } else {
            at
        }
    };
    let name = word(text, at, "api")
        .and_then(|at| word(text, dash(at), "key"))
        .or_else(|| word(text, at, "authtoken"))
        .or_else(|| word(text, at, "access").and_then(|at| word(text, dash(at), "token")))
        .or_else(|| {
            ["token", "secret", "password", "passwd", "pwd"]
                .iter()
                .find_map(|name| word(text, at, name))
        })?;
    let at = sign(text, spaces(text, quote(text, name)))?;
    value(
        text,
        quote(text, spaces(text, at)),
        &['"', '\'', ';', '&', '|', ','],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_environment_files_are_private_names() {
        for name in [".env", ".ENV", ".env.local", ".Env.Production"] {
            assert!(env_name(name), "{name}");
        }
        for name in [
            ".env.example",
            ".ENV.EXAMPLE",
            "env",
            ".environment",
            "a.env",
            "",
        ] {
            assert!(!env_name(name), "{name}");
        }
    }
    #[test]
    fn configuration_is_protected_under_either_spelling_and_when_it_cannot_be_located() {
        let set = Protected::new(
            "c:\\app",
            vec![
                "c:\\app\\.env".into(),
                "c:\\cfg".into(),
                "c:\\real\\audit.jsonl".into(),
            ],
            vec!["c:\\app".into()],
        );
        let same = |key: &str| set.blocked(key, Some(key));
        assert!(same("c:\\app\\.env"));
        assert!(same("c:\\app\\.env.local"));
        assert!(same("c:\\cfg"));
        assert!(same("c:\\cfg\\deep\\file.txt"));
        assert!(!same("c:\\app\\.env.example"));
        assert!(!same("c:\\app\\sub\\.env"));
        assert!(!same("c:\\app\\notes.txt"));
        assert!(!same("c:\\cfgx"));
        assert!(!same("c:\\"));
        // A link with an innocent name that leads to a protected file, and a path that cannot be followed.
        assert!(set.blocked("c:\\app\\link.txt", Some("c:\\real\\audit.jsonl")));
        assert!(set.blocked("c:\\app\\notes.txt", None));
    }
    #[test]
    fn a_folder_that_holds_configuration_is_known_under_either_spelling() {
        let set = Protected::new(
            r"c:\app",
            vec![r"c:\app\.env".into(), r"c:\cfg\deep".into()],
            vec![r"c:\app".into()],
        );
        let same = |key: &str| set.holds(key, key);
        assert!(same(r"c:\app") && same(r"c:\cfg") && same(r"c:\cfg\deep") && same(r"c:\"));
        assert!(!same(r"c:\app\sub") && !same(r"c:\cfg\deep\file.txt") && !same(r"c:\cfgx"));
        // A folder with an innocent name that physically is the one with the configuration.
        assert!(set.holds(r"c:\app\link", r"c:\cfg"));
        assert!(!set.holds(r"c:\app\link", r"c:\other"));
    }
    #[test]
    fn the_audit_trail_shows_labels_but_not_what_follows_them() {
        let secrets = vec!["  fixture-secret-value  ".to_owned()];
        for (text, expected) in [
            (
                "C:\\root\\vault\\password=hunter2 x\\secret.txt",
                "C:\\root\\vault\\password=[REDACTED] x\\secret.txt",
            ),
            (
                "Authorization: Bearer abc.def-1 next",
                "Authorization: Bearer [REDACTED] next",
            ),
            (
                "authorization = 'BEARER  abc' x",
                "authorization = 'BEARER  [REDACTED]' x",
            ),
            ("Authorization: Basic abc", "Authorization: Basic abc"),
            ("X-Api-Key: \"k1\" rest", "X-Api-Key: \"[REDACTED]\" rest"),
            ("token = \"abc\"; rest", "token = \"[REDACTED]\"; rest"),
            (
                "my_API-KEY:v1,PWD=p&x=1",
                "my_API-KEY:[REDACTED],PWD=[REDACTED]&x=1",
            ),
            (
                "authtoken=a access_token=b accessToken=c",
                "authtoken=[REDACTED] access_token=[REDACTED] accessToken=[REDACTED]",
            ),
            ("password = ; passwd:", "password = ; passwd:"),
            ("token secret password", "token secret password"),
            ("x fixture-secret-value y", "x [REDACTED] y"),
            ("file_read", "file_read"),
        ] {
            assert_eq!(scrub(text, &secrets), expected, "{text}");
        }
    }
}
