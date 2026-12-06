//! `file_search` without the disk, as the TS reference does it on JavaScript strings: text is a row of
//! UTF-16 units, a query is a JavaScript regular expression without the `u` flag, and every position
//! and length counts those units.
use crate::pattern;
use crate::text::js_space;
use encoding_rs::{Encoding, UTF_16BE};
use regress::{Flags, Regex};
use std::borrow::Cow;
use std::ops::Range;

/// The longest query, in UTF-16 units.
const MAX_QUERY: usize = 512;
/// A long line is searched in overlapping windows, so that one run of the expression stays bounded.
/// A match longer than the overlap can be missed, as in the reference.
const WINDOW: usize = 4000;
const OVERLAP: usize = 1000;
/// The most that is shown of a matching line.
const SNIPPET: usize = 500;
/// A group that holds a quantifier and is quantified itself, such as `(a+)+`: the reference refuses it.
const NESTED: &str = r"\((?:[^()\\]|\\.)*[+*}](?:[^()\\]|\\.)*\)\s*(?:[+*]|\{\d+,\d*\})";

pub fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A JavaScript expression without the `u` flag, ready to run. `pattern` reads it the way V8 does
/// and settles what the `i` flag means; the engine runs what is left and decides neither.
struct Expression {
    regex: Regex,
    /// The `i` flag: a text is searched in the canonical form of its letters.
    fold: bool,
}

impl Expression {
    /// An expression V8 refuses is refused for the reason V8 gives.
    fn new(source: &[u16], fold: bool) -> Result<Self, String> {
        let plain = pattern::translate(source, fold)?;
        let regex = Regex::from_unicode(plain.iter().copied(), Flags::from(""))
            .map_err(|error| error.text)?;
        Ok(Self { regex, fold })
    }

    /// A text the way the expression is run against it. Unit for unit, so a position in one is the
    /// same position in the other.
    fn text<'a>(&self, text: &'a [u16]) -> Cow<'a, [u16]> {
        if self.fold {
            text.iter().map(|unit| pattern::canonical(*unit)).collect()
        } else {
            Cow::Borrowed(text)
        }
    }

    /// The first match in a text from `text`, like `exec` of an expression without the `g` flag.
    fn first(&self, text: &[u16]) -> Option<Range<usize>> {
        self.regex
            .find_from_ucs2(text, 0)
            .next()
            .map(|found| found.range())
    }
}

/// A compiled `query` (`compileSearchQuery` of the reference).
pub struct Query {
    expression: Expression,
    /// The expression names an edge of the line, so a match at the edge of a window proves nothing.
    anchored: bool,
}

impl Query {
    /// Refused in the words of the reference: too long, a nested quantifier, or not an expression.
    pub fn new(query: &str, case_sensitive: bool) -> Result<Self, String> {
        let text = units(query);
        if text.len() > MAX_QUERY {
            return Err(format!(
                "Search query is too long (max {MAX_QUERY} characters)"
            ));
        }
        let nested = Expression::new(&units(NESTED), false)?;
        if nested.first(&text).is_some() {
            return Err("Search query rejected: nested quantifiers such as (a+)+ can hang the server. Simplify the pattern.".to_owned());
        }
        let flags = if case_sensitive { "" } else { "i" };
        let expression = Expression::new(&text, !case_sensitive).map_err(|reason| {
            format!("Invalid search regex: Invalid regular expression: /{query}/{flags}: {reason}")
        })?;
        Ok(Self {
            expression,
            anchored: query.contains(['^', '$']),
        })
    }

    /// The UTF-16 index of the first match in a line (`findInLine` of the reference).
    pub fn find(&self, line: &[u16]) -> Option<usize> {
        let line = self.expression.text(line);
        if line.len() <= WINDOW {
            return self.expression.first(&line).map(|found| found.start);
        }
        let mut start = 0;
        while start < line.len() {
            let window = &line[start..line.len().min(start + WINDOW)];
            let last = start + WINDOW >= line.len();
            if let Some(found) = self.expression.first(window) {
                // The edge of a window is not the edge of the line: `^` and `$` do not hold there.
                let false_start = start > 0 && found.start == 0;
                let false_end = !last && found.end == window.len();
                if !self.anchored || !(false_start || false_end) {
                    return Some(start + found.start);
                }
            }
            if last {
                break;
            }
            start += WINDOW - OVERLAP;
        }
        None
    }
}

/// A file name pattern (`matchesGlob` of the reference): `*` is any run of units, `?` any one unit,
/// everything else is itself, and case does not count.
pub struct Glob(Expression);

impl Glob {
    pub fn new(pattern: &str) -> Result<Self, String> {
        let mut source = units("^");
        for unit in pattern.encode_utf16() {
            match char::from_u32(u32::from(unit)) {
                Some('*') => source.extend(units(".*")),
                Some('?') => source.extend(units(".")),
                Some('.' | '+' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\') => {
                    source.extend([u16::from(b'\\'), unit]);
                }
                _ => source.push(unit),
            }
        }
        source.extend(units("$"));
        Expression::new(&source, true).map(Self)
    }
    pub fn matches(&self, name: &str) -> bool {
        self.0.first(&self.0.text(&units(name))).is_some()
    }
}

/// The decoder for the code page of a legacy text file.
#[derive(Clone, Copy)]
pub struct Legacy(&'static Encoding);

/// The decoder for a Windows ANSI code page given by its number (`legacyDecoder` of the reference).
/// None for UTF-8 and for a page the reference has no decoder for.
pub fn legacy(code_page: &str) -> Option<Legacy> {
    let number: String = code_page.chars().take_while(char::is_ascii_digit).collect();
    let label = match number.as_str() {
        "" | "65001" => return None,
        "932" => "shift_jis".to_owned(),
        "936" => "gbk".to_owned(),
        "949" => "euc-kr".to_owned(),
        "950" => "big5".to_owned(),
        page => format!("windows-{page}"),
    };
    Encoding::for_label(label.as_bytes()).map(Legacy)
}

/// File bytes as text and the name of their encoding (`decodeText` of the reference): UTF-16 by its
/// byte order mark, UTF-8, otherwise the system code page. None for binary data.
pub fn decode(raw: &[u8], legacy: Option<Legacy>) -> Option<(Vec<u16>, String)> {
    if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        // Unit by unit, whatever the units are; an odd last byte is dropped.
        let text = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return Some((text, "utf-16le".to_owned()));
    }
    if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        let (text, _) = UTF_16BE.decode_with_bom_removal(rest);
        return Some((units(&text), "utf-16be".to_owned()));
    }
    if raw.contains(&0) {
        return None;
    }
    if let Ok(text) = std::str::from_utf8(raw) {
        return Some((units(text), "utf-8".to_owned()));
    }
    Some(match legacy {
        Some(Legacy(encoding)) => {
            let (text, _) = encoding.decode_without_bom_handling(raw);
            (units(&text), encoding.name().to_ascii_lowercase())
        }
        None => (units(&String::from_utf8_lossy(raw)), "utf-8".to_owned()),
    })
}

/// The lines of a text (`split(/\r?\n/)`): a line ends at a line feed and loses the carriage return
/// before it. What follows the last line feed is a line too, and keeps whatever it ends with.
pub fn lines(text: &[u16]) -> Vec<&[u16]> {
    let mut lines: Vec<&[u16]> = text.split(|unit| *unit == 0x0A).collect();
    let ended = lines.len() - 1;
    for line in &mut lines[..ended] {
        let whole: &[u16] = line;
        *line = whole.strip_suffix(&[0x0D]).unwrap_or(whole);
    }
    lines
}

/// What is shown of a matching line (`snippetAround` of the reference): the line without the white
/// space around it, or at most 500 units of it around the match. Always a piece of the line itself,
/// and never half of a surrogate pair.
pub fn snippet(line: &[u16], index: usize) -> &[u16] {
    let space = |unit: &&u16| char::from_u32(u32::from(**unit)).is_some_and(js_space);
    let lead = line.iter().take_while(space).count();
    let tail = line[lead..].iter().rev().take_while(space).count();
    let trimmed = &line[lead..line.len() - tail];
    if trimmed.len() <= SNIPPET {
        return trimmed;
    }
    let at = index.saturating_sub(lead).min(trimmed.len());
    let mut start = at.saturating_sub(100).min(trimmed.len() - SNIPPET);
    // Off a split pair forwards: backwards would push the end of the piece into a match at the end.
    if aligned(trimmed, start) != start {
        start += 1;
    }
    let end = aligned(trimmed, trimmed.len().min(start + SNIPPET));
    &trimmed[start..end]
}

/// `index`, or the unit before it when it points between the halves of a surrogate pair.
fn aligned(text: &[u16], index: usize) -> usize {
    let split = index > 0
        && index < text.len()
        && (0xDC00..=0xDFFF).contains(&text[index])
        && (0xD800..=0xDBFF).contains(&text[index - 1]);
    index - usize::from(split)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(query: &str, exact: bool, line: &str) -> Option<usize> {
        Query::new(query, exact)
            .unwrap_or_else(|said| panic!("{query}: {said}"))
            .find(&units(line))
    }
    fn shown(line: &[u16], index: usize) -> String {
        String::from_utf16_lossy(snippet(line, index))
    }

    #[test]
    fn a_query_is_a_javascript_expression_and_a_position_counts_utf16_units() {
        assert_eq!(found("needle", false, "a NEEDLE"), Some(2));
        assert_eq!(found("needle", true, "a NEEDLE"), None);
        assert_eq!(found(r"\bword\b", false, "sword word"), Some(6));
        assert_eq!(found("(?<=pre)x", false, "x prex"), Some(5));
        assert_eq!(found(r"(a)\1", false, "aba aa"), Some(4));
        assert_eq!(found("\u{44f}", false, "\u{42f}"), Some(0));
        assert_eq!(found("$", false, ""), Some(0));
        // Without the `u` flag an emoji is two units: for a column, for `.` and for a quantifier.
        assert_eq!(found("x", false, "\u{1f600}x"), Some(2));
        assert_eq!(found("^..x$", false, "\u{1f600}x"), Some(0));
        assert_eq!(found("^.x$", false, "\u{1f600}x"), None);
        assert_eq!(found("\u{1f600}{2}", false, "\u{1f600}\u{1f600}"), None);
    }

    #[test]
    fn a_query_the_reference_refuses_is_refused_in_its_words() {
        let said = |query: &str| Query::new(query, false).err().unwrap_or_default();
        let long = "Search query is too long (max 512 characters)";
        assert_eq!(said(&"a".repeat(513)), long);
        assert_eq!(said(&"a".repeat(512)), "");
        assert_eq!(said(&"\u{1f600}".repeat(257)), long); // 514 units.
        let nested = "Search query rejected: nested quantifiers such as (a+)+ can hang the server. Simplify the pattern.";
        for query in ["(a+)+", r"(\w*)*", "(a{2,})+", "(a+){2,}", "x(a*b) *"] {
            assert_eq!(said(query), nested, "{query}");
        }
        for query in ["(a+)", "(a)+", "(a+)?", "(a+){2}", "((a+))+"] {
            assert_eq!(said(query), "", "{query}");
        }
        // What Node 22 says about each of these after "Invalid regular expression: /<query>/i: ".
        for (query, reason) in [
            ("(", "Unterminated group"),
            ("((a)", "Unterminated group"),
            ("(?:", "Unterminated group"),
            (")", "Unmatched ')'"),
            ("a)b(", "Unmatched ')'"),
            (r"(?<a>x)\k<a>)", "Unmatched ')'"),
            ("[a", "Unterminated character class"),
            ("[a-", "Unterminated character class"),
            ("[\\]", "Unterminated character class"),
            ("*", "Nothing to repeat"),
            ("a**", "Nothing to repeat"),
            ("a|*", "Nothing to repeat"),
            ("(*)", "Nothing to repeat"),
            ("^*", "Nothing to repeat"),
            ("$+", "Nothing to repeat"),
            (r"\b+", "Nothing to repeat"),
            ("{1}", "Nothing to repeat"),
            ("a{1}{2}", "Nothing to repeat"),
            ("a{2}+", "Nothing to repeat"),
            ("*(?<a>x)(?<a>y)", "Nothing to repeat"),
            ("a{2,1}", "numbers out of order in {} quantifier"),
            ("a{99999999999,1}", "numbers out of order in {} quantifier"),
            ("(?<=a){2,1}", "numbers out of order in {} quantifier"),
            ("\\", r"\ at end of pattern"),
            ("[\\", r"\ at end of pattern"),
            ("[z-a]", "Range out of order in character class"),
            (r"[\x7a-\x61]", "Range out of order in character class"),
            ("(?", "Invalid group"),
            ("(?a)", "Invalid group"),
            ("(?<1>a)", "Invalid capture group name"),
            ("(?<a", "Invalid capture group name"),
            ("(?<", "Invalid capture group name"),
            ("(?<a b>x)", "Invalid capture group name"),
            (r"(?<a>x)\k<1>", "Invalid capture group name"),
            ("(?<a>x)(?<a>y)", "Duplicate capture group name"),
            ("(?<a>x)(?<a>y)*", "Duplicate capture group name"),
            (r"(?<a>x)\k", "Invalid named reference"),
            (r"(?<a>x)\k<b>", "Invalid named capture referenced"),
            (r"\k<b>(?<a>x)", "Invalid named capture referenced"),
            ("(?<=a)*", "Invalid quantifier"),
            ("(?<!a)+", "Invalid quantifier"),
            ("(?<=a)*?", "Invalid quantifier"),
        ] {
            let whole =
                format!("Invalid search regex: Invalid regular expression: /{query}/i: {reason}");
            assert_eq!(said(query), whole, "{query}");
        }
        assert_eq!(
            Query::new("(", true).err().as_deref(),
            Some("Invalid search regex: Invalid regular expression: /(/: Unterminated group")
        );
    }

    #[test]
    fn a_name_pattern_is_a_glob_where_only_the_star_and_the_question_mark_are_special() {
        let fits = |pattern: &str, name: &str| {
            Glob::new(pattern)
                .unwrap_or_else(|said| panic!("{pattern}: {said}"))
                .matches(name)
        };
        for (pattern, name, expected) in [
            ("*.ts", "a.TS", true),
            ("*.ts", "a.tsx", false),
            ("?1.txt", "01.txt", true),
            ("?1.txt", "1.txt", false),
            ("*config*", "my-config.yaml", true),
            ("[x].txt", "[x].txt", true),
            ("[x].txt", "x.txt", false),
            ("plus+.txt", "plus+.txt", true),
            ("plus+.txt", "pluss.txt", false),
            ("a.b", "aXb", false),
            ("x.y.z", "x.y.z", true),
            ("{c}.txt", "{c}.txt", true),
            ("(p)|q", "(p)|q", true),
            ("(p)|q", "q", false),
            ("*$.txt", "dollar$.txt", true),
            ("^a", "^a", true),
            (r"a\b", r"a\b", true),
            ("*", "", true),
            ("", "", true),
            ("", "a", false),
            ("?", "\u{1f600}", false),
            ("??", "\u{1f600}", true),
            // Case as an expression with the `i` flag has it: a long s is no s, a kelvin sign no k.
            ("s*", "\u{17f}ile", false),
            ("\u{17f}*", "Sile", false),
            ("k.txt", "\u{212a}.txt", false),
            ("\u{3c3}*", "\u{3c2}.txt", true),
            ("\u{e9}t\u{e9}.txt", "\u{c9}t\u{c9}.TXT", true),
        ] {
            assert_eq!(fits(pattern, name), expected, "{pattern} on {name}");
        }
    }

    #[test]
    fn bytes_are_text_by_their_mark_then_as_utf8_then_in_the_system_code_page() {
        let text = |raw: &[u8], legacy: Option<Legacy>| {
            decode(raw, legacy).map(|(text, name)| (String::from_utf16_lossy(&text), name))
        };
        let some = |text: &str, name: &str| Some((text.to_owned(), name.to_owned()));
        assert_eq!(
            text(b"plain \xd0\xb6", None),
            some("plain \u{436}", "utf-8")
        );
        // The mark of UTF-8 stays in the text, as in the reference.
        assert_eq!(text(b"\xef\xbb\xbfx", None), some("\u{feff}x", "utf-8"));
        // UTF-16 by its mark: an odd last byte is dropped from one order and replaced in the other.
        assert_eq!(
            text(b"\xff\xfe\x36\x04x\x00y", None),
            some("\u{436}x", "utf-16le")
        );
        assert_eq!(
            text(b"\xfe\xff\x04\x36\x00x\x00", None),
            some("\u{436}x\u{fffd}", "utf-16be")
        );
        assert_eq!(text(b"\xff\xfe", None), some("", "utf-16le"));
        // A zero byte without a mark of UTF-16 means the file is not text.
        assert_eq!(text(b"a\x00b", None), None);
        // Not UTF-8: the system code page, or UTF-8 with replacements when there is none.
        assert_eq!(
            text(b"\xe6 x", legacy("1251")),
            some("\u{436} x", "windows-1251")
        );
        assert_eq!(
            text(b"\xe6 x", legacy("1252")),
            some("\u{e6} x", "windows-1252")
        );
        assert_eq!(text(b"\xe6 x", None), some("\u{fffd} x", "utf-8"));
        assert_eq!(
            text(b"\x93\xfa", legacy("932")),
            some("\u{65e5}", "shift_jis")
        );
        for page in ["65001", "", "437", "x1251"] {
            assert!(legacy(page).is_none(), "{page}");
        }
        let name = |page: &str| legacy(page).map(|Legacy(found)| found.name().to_ascii_lowercase());
        for (page, expected) in [
            ("936", "gbk"),
            ("949", "euc-kr"),
            ("950", "big5"),
            ("874", "windows-874"),
            ("1250\r", "windows-1250"),
        ] {
            assert_eq!(name(page).as_deref(), Some(expected), "{page}");
        }
    }

    #[test]
    fn a_line_ends_at_a_line_feed_and_loses_the_carriage_return_before_it() {
        let split = |text: &str| {
            lines(&units(text))
                .iter()
                .map(|line| String::from_utf16_lossy(line))
                .collect::<Vec<_>>()
        };
        assert_eq!(split("a\r\nb\nc\rd\r"), ["a", "b", "c\rd\r"]);
        assert_eq!(split("a\r\r\n\n"), ["a\r", "", ""]);
        assert_eq!(split(""), [""]);
    }

    #[test]
    fn a_long_line_is_shown_around_the_match_and_no_pair_is_split() {
        assert_eq!(shown(&units("\t  a NEEDLE \u{a0}\u{feff}"), 5), "a NEEDLE");
        assert_eq!(shown(&units("   "), 0), "");
        let long = units(&format!("{}NEEDLE{}", "a".repeat(700), "b".repeat(700)));
        assert_eq!(
            shown(&long, 700),
            format!("{}NEEDLE{}", "a".repeat(100), "b".repeat(394))
        );
        assert_eq!(shown(&long, 0), "a".repeat(500));
        assert_eq!(shown(&long, 1405), "b".repeat(500));
        // White space before the line is not counted, and a match inside it starts the piece.
        let padded = units(&format!("   {}NEEDLE   ", "y".repeat(600)));
        assert_eq!(shown(&padded, 603), format!("{}NEEDLE", "y".repeat(494)));
        assert_eq!(shown(&padded, 1), "y".repeat(500));
        // The piece would start on the second half of a pair and end on one: both halves stay out.
        let face = "\u{1f600}";
        let pairs = units(&format!("x{}yNEEDLE{}", face.repeat(300), face.repeat(300)));
        assert_eq!(
            shown(&pairs, 602),
            format!("{}yNEEDLE{}", face.repeat(49), face.repeat(197))
        );
    }

    #[test]
    fn a_line_longer_than_a_window_is_searched_in_overlapping_windows() {
        let needle = Query::new("NEEDLE", true).unwrap_or_else(|said| panic!("{said}"));
        for before in [3993, 3994, 3995, 6999, 7000, 12_345] {
            let line = units(&format!("{}NEEDLE", "a".repeat(before)));
            assert_eq!(needle.find(&line), Some(before), "{before}");
        }
        // The edge of a window is not the edge of the line.
        let long = format!("START{}END", "c".repeat(8000));
        for (query, expected) in [
            ("^START", Some(0)),
            ("END$", Some(8005)),
            ("^c", None),
            ("c$", None),
            ("c", Some(5)),
        ] {
            assert_eq!(found(query, true, &long), expected, "{query}");
        }
        // A match longer than the overlap that no window holds whole is missed, as in the reference.
        let run = |before: usize| {
            format!(
                "{}{}{}",
                "e".repeat(before),
                "d".repeat(1500),
                "e".repeat(2500)
            )
        };
        assert_eq!(found("d{1500}", true, &run(2500)), Some(2500));
        assert_eq!(found("d{1500}", true, &run(2800)), None);
    }
}
