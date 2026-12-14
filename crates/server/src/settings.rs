//! Where the server's settings come from (SPEC-011 R4c, FR-1).
//!
//! As in the TS reference, the environment file is read once at start: `DOTENV_PATH` when it is set in the
//! environment, otherwise `.env` in the working folder. A variable that is already in the environment wins
//! over the file, and a missing file is no error. The reference puts the file's values into its own
//! environment, so the commands it runs see them too; [`file_only`] gives those values for that.
//!
//! Nothing here prints a value: the file holds the owner's keys.

use std::{collections::HashMap, env, fs, path::PathBuf, sync::OnceLock};

static FILE: OnceLock<HashMap<String, String>> = OnceLock::new();

fn file() -> &'static HashMap<String, String> {
    FILE.get_or_init(|| {
        let named = env::var("DOTENV_PATH").ok();
        let path = match named.as_deref() {
            Some(path) => PathBuf::from(path),
            None => PathBuf::from(".env"),
        };
        let path = if path.is_absolute() {
            path
        } else {
            env::current_dir()
                .map(|dir| dir.join(&path))
                .unwrap_or(path)
        };
        fs::read(&path)
            .ok()
            .map(|bytes| {
                parse(&String::from_utf8_lossy(&bytes))
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// A setting: the environment first, then the environment file.
pub fn var(name: &str) -> Option<String> {
    let raw = raw(name)?;
    // SPEC-015, third slice: a sealed secret opens only for this Windows user on this computer.
    if mcp_terminal_handles::secret::is_sealed(&raw) {
        mcp_terminal_handles::secret::open(&raw).ok()
    } else {
        Some(raw)
    }
}

fn raw(name: &str) -> Option<String> {
    env::var(name).ok().or_else(|| file().get(name).cloned())
}

/// SPEC-015, third slice: the first setting that is sealed but does not open here; it stops the start.
pub fn unopened() -> Option<String> {
    let mut names: Vec<String> = file()
        .keys()
        .cloned()
        .chain(env::vars_os().filter_map(|(name, _)| name.into_string().ok()))
        .collect();
    names.sort();
    names.dedup();
    names.into_iter().find(|name| {
        raw(name).is_some_and(|value| {
            mcp_terminal_handles::secret::is_sealed(&value)
                && mcp_terminal_handles::secret::open(&value).is_err()
        })
    })
}

/// The file's values that the environment does not already have, for the environment of a command.
pub fn file_only() -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = file()
        .iter()
        .filter(|(name, _)| env::var_os(name).is_none())
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    pairs.sort();
    pairs
}

/// The lines of an environment file as dotenv 18 reads them: `KEY=value`, `export KEY=value` and
/// `KEY: value`; single, double and backtick quotes, a quoted value may span lines; `\n` and `\r` in double
/// quotes become line breaks; `#` starts a comment outside quotes; a later line wins over an earlier one.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let chars: Vec<char> = text.chars().collect();
    let mut found: Vec<(String, String)> = Vec::new();
    let mut at = 0;
    let line_end = |from: usize| {
        chars[from..]
            .iter()
            .position(|c| *c == '\n')
            .map_or(chars.len(), |n| from + n)
    };
    while at < chars.len() {
        let end = line_end(at);
        let mut i = at;
        while i < end && chars[i].is_whitespace() {
            i += 1;
        }
        // `export` followed by space is only a prefix.
        let rest: String = chars[i..end].iter().collect();
        if let Some(after) = rest.strip_prefix("export")
            && after.starts_with(|c: char| c.is_whitespace())
        {
            i += 6;
            while i < end && chars[i].is_whitespace() {
                i += 1;
            }
        }
        let key_start = i;
        while i < end
            && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '.' || chars[i] == '-')
        {
            i += 1;
        }
        let key: String = chars[key_start..i].iter().collect();
        let mut j = i;
        while j < end && (chars[j] == ' ' || chars[j] == '\t') {
            j += 1;
        }
        // `KEY=value` or `KEY: value`, the colon followed by a space.
        let separated = (j < end && chars[j] == '=')
            || (j + 1 < end && chars[j] == ':' && chars[j + 1].is_whitespace());
        if separated {
            j += 1;
        }
        if key.is_empty() || !separated {
            at = end + 1;
            continue;
        }
        while j < end && (chars[j] == ' ' || chars[j] == '\t') {
            j += 1;
        }
        let mut value: String;
        let mut next = end + 1;
        if j < chars.len() && matches!(chars[j], '\'' | '"' | '`') {
            let quote = chars[j];
            let mut k = j + 1;
            let mut closed = None;
            while k < chars.len() {
                if chars[k] == '\\' && k + 1 < chars.len() && chars[k + 1] == quote {
                    k += 2;
                    continue;
                }
                if chars[k] == quote {
                    closed = Some(k);
                    break;
                }
                k += 1;
            }
            match closed {
                Some(close) => {
                    value = chars[j + 1..close].iter().collect();
                    if quote == '"' {
                        value = value.replace("\\n", "\n").replace("\\r", "\r");
                    }
                    next = line_end(close) + 1;
                }
                None => {
                    // No closing quote: dotenv keeps the line as it is, quote included.
                    let raw: String = chars[j..end].iter().collect();
                    value = raw.split('#').next().unwrap_or("").trim().to_owned();
                }
            }
        } else {
            let raw: String = chars[j..end].iter().collect();
            value = raw.split('#').next().unwrap_or("").trim().to_owned();
        }
        found.retain(|(name, _)| *name != key);
        found.push((key, value));
        at = next;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn get(text: &str, key: &str) -> Option<String> {
        parse(text)
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    #[test]
    fn lines_quotes_and_comments_read_as_dotenv_reads_them() {
        let text = "# a comment\r\nPORT=31000\nexport HOST = 127.0.0.1  # trailing\nNAME: plain\nSINGLE='a # b'\nDOUBLE=\"one\\ntwo\"\nBACK=`x`\nMULTI=\"first\nsecond\"\nEMPTY=\nPORT=31001\nnot a line\n";
        assert_eq!(get(text, "PORT").as_deref(), Some("31001"));
        assert_eq!(get(text, "HOST").as_deref(), Some("127.0.0.1"));
        assert_eq!(get(text, "NAME").as_deref(), Some("plain"));
        assert_eq!(get(text, "SINGLE").as_deref(), Some("a # b"));
        assert_eq!(get(text, "DOUBLE").as_deref(), Some("one\ntwo"));
        assert_eq!(get(text, "BACK").as_deref(), Some("x"));
        assert_eq!(get(text, "MULTI").as_deref(), Some("first\nsecond"));
        assert_eq!(get(text, "EMPTY").as_deref(), Some(""));
        assert_eq!(get(text, "not"), None);
    }
}
