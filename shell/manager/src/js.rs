//! What JavaScript means by whitespace, length and parseInt. The recorded answers of the old manager are the reference,
//! and they were made in these terms (SPEC-012 FR-2, FR-6).

/// `\s` of a JavaScript regular expression, which is also what `String.prototype.trim` removes.
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `text.length`: UTF-16 code units.
pub fn len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// `Number.parseInt(text, 10)`; `None` is NaN.
pub fn parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(is_space);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let value: f64 = digits[..end].parse().ok()?;
    Some(if negative { -value } else { value })
}

/// A number as `String(number)` prints it, for the whole numbers a port can be.
pub fn number(value: f64) -> serde_json::Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        // The check above makes the conversion exact.
        #[allow(clippy::cast_possible_truncation)]
        return serde_json::Value::from(value as i64);
    }
    serde_json::Number::from_f64(value).map_or(serde_json::Value::Null, serde_json::Value::Number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_what_javascript_trims() {
        assert_eq!(trim("\u{FEFF} a b\u{2028}\r\n"), "a b");
        assert_eq!(
            trim("\u{85}a"),
            "\u{85}a",
            "U+0085 is not whitespace in JavaScript"
        );
    }

    #[test]
    fn counts_utf16_units() {
        assert_eq!(len("k\u{1F600}"), 3);
    }

    #[test]
    fn parses_the_leading_integer() {
        assert_eq!(parse_int("31a"), Some(31.0));
        assert_eq!(parse_int("  -5"), Some(-5.0));
        assert_eq!(parse_int("a1"), None);
        assert_eq!(parse_int(""), None);
        assert_eq!(number(31.0), serde_json::json!(31));
    }
}
