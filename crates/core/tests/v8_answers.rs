//! The expressions of `file_search` against what V8 itself answers. The answers are recorded in
//! `v8-answers.txt` by `tests/rust/v8-answers.mjs`, which asks the Node of the TS reference.
use mcp_terminal_core::search::Query;

/// A field of the recorded table as UTF-16 units: `%XXXX` is one unit, anything else is itself.
fn units(field: &str) -> Vec<u16> {
    let mut units = Vec::new();
    let mut rest = field;
    while let Some(first) = rest.chars().next() {
        if first == '%' {
            units.push(u16::from_str_radix(&rest[1..5], 16).expect("four hexadecimal digits"));
            rest = &rest[5..];
        } else {
            units.push(u16::try_from(u32::from(first)).expect("printable ASCII"));
            rest = &rest[1..];
        }
    }
    units
}

#[test]
fn every_recorded_answer_of_v8_is_the_answer_here() {
    let table = include_str!("v8-answers.txt");
    let mut differ = Vec::new();
    let mut asked = 0;
    for line in table.lines().filter(|line| !line.starts_with('#')) {
        let fields: Vec<&str> = line.split('\t').collect();
        let [flags, query, text, expected] = fields[..] else {
            panic!("a line of four fields: {line}");
        };
        let exact = flags == "-";
        let query = String::from_utf16(&units(query)).expect("a query is valid text");
        let answer = match Query::new(&query, exact) {
            Ok(found) => found
                .find(&units(text))
                .map_or_else(|| "-".to_owned(), |index| index.to_string()),
            Err(said) => {
                let flags = if exact { "" } else { "i" };
                let head =
                    format!("Invalid search regex: Invalid regular expression: /{query}/{flags}: ");
                said.strip_prefix(head.as_str())
                    .map_or_else(|| format!("?{said}"), |reason| format!("!{reason}"))
            }
        };
        asked += 1;
        if answer != expected {
            differ.push(format!("{line}\n    here: {answer}"));
        }
    }
    assert!(asked > 400, "the table was read: {asked} answers");
    assert!(
        differ.is_empty(),
        "{} of {asked} answers differ:\n{}",
        differ.len(),
        differ.join("\n")
    );
}
