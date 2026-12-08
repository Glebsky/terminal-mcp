//! Reads the text of a `.env` file as `dotenv.parse` of the Electron manager reads it (SPEC-012 FR-6).
//! The two regular expressions are those of dotenv, with `\s`, `.`, `^` and `$` written out the way
//! JavaScript understands them.

use crate::js;
use fancy_regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

const S: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
const LINE_START: &str = r"(?:\A|(?<=[\n\r\x{2028}\x{2029}]))";
const LINE_END: &str = r"(?=[\n\r\x{2028}\x{2029}]|\z)";
const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

/// `/(?:^|^)\s*(?:export\s+)?([\w.-]+)(?:\s*=\s*?|:\s+?)(\s*'(?:\\'|[^'])*'|\s*"(?:\\"|[^"])*"|\s*`(?:\\`|[^`])*`|[^#\r\n]+)?\s*(?:#.*)?(?:$|$)/mg`
static LINE: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = format!(
        r#"{LINE_START}{S}*(?:export{S}+)?([A-Za-z0-9_.\-]+)(?:{S}*={S}*?|:{S}+?)({S}*'(?:\\'|[^'])*'|{S}*"(?:\\"|[^"])*"|{S}*`(?:\\`|[^`])*`|[^#\r\n]+)?{S}*(?:#{DOT}*)?{LINE_END}"#
    );
    Regex::new(&pattern).expect("the line pattern of dotenv is a valid expression")
});

/// `/^(['"`])([\s\S]*)\1$/mg`
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = format!(r#"{LINE_START}(['"`])([\x00-\x{{10FFFF}}]*)\1{LINE_END}"#);
    Regex::new(&pattern).expect("the quote pattern of dotenv is a valid expression")
});

/// `value.replace(QUOTED, "$2")`.
fn unquote(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut done = 0;
    for found in QUOTED.captures_iter(value) {
        let Ok(found) = found else { break };
        let (Some(whole), Some(inner)) = (found.get(0), found.get(2)) else {
            break;
        };
        out.push_str(&value[done..whole.start()]);
        out.push_str(inner.as_str());
        done = whole.end();
    }
    out.push_str(&value[done..]);
    out
}

/// The keys and values of the text. A key written twice keeps its last value.
pub fn parse(source: &str) -> BTreeMap<String, String> {
    let text = source.replace("\r\n", "\n").replace('\r', "\n");
    let mut values = BTreeMap::new();
    for found in LINE.captures_iter(&text) {
        let Ok(found) = found else { break };
        let Some(key) = found.get(1) else { continue };
        let raw = js::trim(found.get(2).map_or("", |value| value.as_str()));
        let mut value = unquote(raw);
        if raw.starts_with('"') {
            value = value.replace("\\n", "\n").replace("\\r", "\r");
        }
        values.insert(key.as_str().to_owned(), value);
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str, key: &str) -> Option<String> {
        parse(text).get(key).cloned()
    }

    #[test]
    fn plain_quoted_and_commented_values() {
        assert_eq!(one("A=1", "A").as_deref(), Some("1"));
        assert_eq!(one("export A=yes", "A").as_deref(), Some("yes"));
        assert_eq!(one("A = around  ", "A").as_deref(), Some("around"));
        assert_eq!(
            one("A='it has # no comment'", "A").as_deref(),
            Some("it has # no comment")
        );
        assert_eq!(one("A=value # comment", "A").as_deref(), Some("value"));
        assert_eq!(one("A=", "A").as_deref(), Some(""));
        assert_eq!(one("A=`back`", "A").as_deref(), Some("back"));
        assert_eq!(one("A: yes", "A").as_deref(), Some("yes"));
        assert_eq!(
            one("dotted.name-1=ok", "dotted.name-1").as_deref(),
            Some("ok")
        );
    }

    #[test]
    fn only_double_quotes_expand_line_breaks() {
        assert_eq!(
            one(r#"A="line\none\rtwo""#, "A").as_deref(),
            Some("line\none\rtwo")
        );
        assert_eq!(one(r"A='line\none'", "A").as_deref(), Some(r"line\none"));
    }

    #[test]
    fn a_quoted_value_may_span_lines_and_the_last_duplicate_wins() {
        assert_eq!(
            one("A=\"first\r\nsecond\"\r\nB=2", "A").as_deref(),
            Some("first\nsecond")
        );
        assert_eq!(one("A=first\nA=second\n", "A").as_deref(), Some("second"));
    }

    #[test]
    fn a_comment_line_gives_nothing() {
        assert!(parse("# kept comment\n").is_empty());
    }
}
