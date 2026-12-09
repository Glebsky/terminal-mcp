//! Tool results as the TS reference prints them: `JSON.stringify(value, replacer, 2)`, with the keys
//! in the order they were written and every string passed through the caller's masking first.

#[derive(Clone)]
pub enum Json {
    Null,
    Bool(bool),
    Num(u64),
    Str(String),
    /// Text as JavaScript holds it, in UTF-16 units. Half of a surrogate pair is written as an escape.
    Wide(Vec<u16>),
    List(Vec<Json>),
    Map(Vec<(&'static str, Json)>),
}

impl Json {
    pub fn pretty(&self, mask: &dyn Fn(&str) -> String) -> String {
        let mut out = String::new();
        self.write(&mut out, 0, mask);
        out
    }
    fn write(&self, out: &mut String, depth: usize, mask: &dyn Fn(&str) -> String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
            Json::Num(number) => out.push_str(&number.to_string()),
            Json::Str(text) => quote(out, &mask(text.as_str())),
            Json::Wide(units) => {
                // Whole characters are masked and written as any text; a lone half is no character.
                out.push('"');
                let mut run = String::new();
                for unit in char::decode_utf16(units.iter().copied()) {
                    match unit {
                        Ok(c) => run.push(c),
                        Err(lone) => {
                            escape(out, &mask(&run));
                            run.clear();
                            out.push_str(&format!("\\u{:04x}", lone.unpaired_surrogate()));
                        }
                    }
                }
                escape(out, &mask(&run));
                out.push('"');
            }
            Json::List(items) if items.is_empty() => out.push_str("[]"),
            Json::Map(fields) if fields.is_empty() => out.push_str("{}"),
            Json::List(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    line(out, depth + 1, index == 0);
                    item.write(out, depth + 1, mask);
                }
                line(out, depth, true);
                out.push(']');
            }
            Json::Map(fields) => {
                out.push('{');
                for (index, (key, value)) in fields.iter().enumerate() {
                    line(out, depth + 1, index == 0);
                    quote(out, &mask(key));
                    out.push_str(": ");
                    value.write(out, depth + 1, mask);
                }
                line(out, depth, true);
                out.push('}');
            }
        }
    }
    /// One string as `JSON.stringify` writes it.
    pub fn quoted(text: &str) -> String {
        let mut out = String::new();
        quote(&mut out, text);
        out
    }
}

/// A new line at the given depth; every item but the first of its list is preceded by a comma.
fn line(out: &mut String, depth: usize, first: bool) {
    out.push_str(if first { "\n" } else { ",\n" });
    out.push_str(&"  ".repeat(depth));
}

fn quote(out: &mut String, text: &str) {
    out.push('"');
    escape(out, text);
    out.push('"');
}

/// The inside of a string as `JSON.stringify` writes it.
fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_like_json_stringify_with_two_spaces_and_keeps_the_order_of_keys() {
        let value = Json::Map(vec![
            ("root", Json::Str("C:\\dir \"x\"".into())),
            (
                "entries",
                Json::List(vec![
                    Json::Map(vec![("size", Json::Num(4))]),
                    Json::List(vec![]),
                ]),
            ),
            ("truncated", Json::Bool(false)),
            ("empty", Json::Map(vec![])),
        ]);
        let expected = "{\n  \"root\": \"C:\\\\dir \\\"x\\\"\",\n  \"entries\": [\n    {\n      \"size\": 4\n    },\n    []\n  ],\n  \"truncated\": false,\n  \"empty\": {}\n}";
        assert_eq!(value.pretty(&|text| text.to_owned()), expected);
    }
    #[test]
    fn control_characters_are_escaped_and_other_text_is_left_alone() {
        let text = "\u{0}\u{8}\t\n\u{b}\u{c}\r\u{1f}\u{7f}\u{e9}\u{1f600}\u{2028}/";
        // The first escape is put together from two parts, so that no tool on the way reads it as a NUL.
        let expected = format!(
            "\"\\u{}\\b\\t\\n\\u000b\\f\\r\\u001f\u{7f}\u{e9}\u{1f600}\u{2028}/\"",
            "0000"
        );
        assert_eq!(Json::quoted(text), expected);
    }
    #[test]
    fn utf16_text_keeps_its_pairs_and_writes_a_lone_half_as_an_escape() {
        let plain = |text: &str| text.to_owned();
        let units = vec![0x61, 0xd83d, 0xde00, 0x22, 0xd83d, 0x62, 0xde00, 0x0a];
        assert_eq!(
            Json::Wide(units).pretty(&plain),
            "\"a\u{1f600}\\\"\\ud83db\\ude00\\n\""
        );
        let text = Json::Wide("the key x".encode_utf16().collect());
        assert_eq!(
            text.pretty(&|text| text.replace("key", "[X]")),
            "\"the [X] x\""
        );
    }
    #[test]
    fn masking_reaches_values_and_keys_before_they_are_escaped() {
        let value = Json::Map(vec![("next_offset", Json::Str("a \"key\" b".into()))]);
        let mask = |text: &str| text.replace("\"key\"", "[X]").replace("next_offset", "[X]");
        assert_eq!(value.pretty(&mask), "{\n  \"[X]\": \"a [X] b\"\n}");
    }
}
