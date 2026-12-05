//! Tool arguments checked as the TS reference checks them (its zod schemas), with the same wording:
//! a caller gets one answer for one mistake, whichever server it talks to.
use serde_json::{Map, Value};

/// The largest whole number JavaScript counts exactly; the reference accepts no integer beyond it.
const SAFE: f64 = 9_007_199_254_740_991.0;

fn kind(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

/// The arguments of one call. Read every field in the order of the schema, then `accept`.
pub struct Input<'a> {
    tool: &'a str,
    fields: Option<&'a Map<String, Value>>,
    issues: Vec<String>,
}

impl<'a> Input<'a> {
    pub fn new(tool: &'a str, fields: Option<&'a Map<String, Value>>) -> Self {
        Self {
            tool,
            fields,
            issues: Vec::new(),
        }
    }
    fn value(&self, name: &str) -> Option<&'a Value> {
        self.fields.and_then(|fields| fields.get(name))
    }
    fn issue(&mut self, name: &str, text: String) {
        self.issues.push(format!("{text} at {name}"));
    }
    /// `z.string().min(1)`
    pub fn text(&mut self, name: &str) -> &'a str {
        match self.value(name) {
            Some(Value::String(text)) if !text.is_empty() => return text.as_str(),
            Some(Value::String(_)) => {
                let text = "Too small: expected string to have >=1 characters";
                self.issue(name, text.to_owned());
            }
            other => {
                let text = format!("Invalid input: expected string, received {}", kind(other));
                self.issue(name, text);
            }
        }
        ""
    }
    /// `z.string()`: any text, an empty one too.
    pub fn any(&mut self, name: &str) -> &'a str {
        match self.value(name) {
            Some(Value::String(text)) => text.as_str(),
            other => {
                let text = format!("Invalid input: expected string, received {}", kind(other));
                self.issue(name, text);
                ""
            }
        }
    }
    /// `z.string().optional()`
    pub fn maybe(&mut self, name: &str) -> Option<&'a str> {
        match self.value(name) {
            None => None,
            Some(Value::String(text)) => Some(text.as_str()),
            other => {
                let text = format!("Invalid input: expected string, received {}", kind(other));
                self.issue(name, text);
                None
            }
        }
    }
    /// `z.boolean().default(false)`
    pub fn flag(&mut self, name: &str) -> bool {
        match self.value(name) {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            other => {
                let text = format!("Invalid input: expected boolean, received {}", kind(other));
                self.issue(name, text);
                false
            }
        }
    }
    /// `z.enum(options).default(options[0])`: which option was chosen.
    pub fn choice(&mut self, name: &str, options: &[&str]) -> usize {
        let chosen = match self.value(name) {
            None => Some(0),
            Some(Value::String(text)) => options.iter().position(|option| *option == text.as_str()),
            Some(_) => None,
        };
        chosen.unwrap_or_else(|| {
            let listed: Vec<String> = options
                .iter()
                .map(|option| format!("\"{option}\""))
                .collect();
            let text = format!("Invalid option: expected one of {}", listed.join("|"));
            self.issue(name, text);
            0
        })
    }
    /// `z.number().int()`, then `.positive()` or `.nonnegative()`, then `.max(most)`. `None` when the
    /// argument is absent or wrong.
    pub fn whole(&mut self, name: &str, positive: bool, most: Option<u64>) -> Option<u64> {
        let number = match self.value(name) {
            None => return None,
            Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
            other => {
                let text = format!("Invalid input: expected number, received {}", kind(other));
                self.issue(name, text);
                return None;
            }
        };
        if number.fract() != 0.0 {
            // Not a whole number: the reference checks nothing more about this field.
            self.issue(
                name,
                "Invalid input: expected int, received number".to_owned(),
            );
            return None;
        }
        let before = self.issues.len();
        if number > SAFE {
            self.issue(
                name,
                "Too big: expected int to be <=9007199254740991".to_owned(),
            );
        } else if number < -SAFE {
            self.issue(
                name,
                "Too small: expected int to be >=-9007199254740991".to_owned(),
            );
        }
        if positive && number <= 0.0 {
            self.issue(name, "Too small: expected number to be >0".to_owned());
        } else if !positive && number < 0.0 {
            self.issue(name, "Too small: expected number to be >=0".to_owned());
        }
        if let Some(most) = most.filter(|most| number > *most as f64) {
            self.issue(name, format!("Too big: expected number to be <={most}"));
        }
        (self.issues.len() == before).then_some(number as u64)
    }
    /// Nothing to object to, or everything the reference says about these arguments.
    pub fn accept(self) -> Result<(), String> {
        let issues = match self.fields {
            Some(_) => self.issues,
            // No arguments at all is one mistake, not one per field.
            None => vec!["Invalid input: expected object, received undefined".to_owned()],
        };
        if issues.is_empty() {
            return Ok(());
        }
        Err(format!(
            "MCP error -32602: Input validation error: Invalid arguments for tool {}: {}",
            self.tool,
            issues.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What the reference would say about these arguments, without the fixed opening words.
    fn said(arguments: Value, read: impl FnOnce(&mut Input)) -> String {
        let mut input = Input::new("tool", arguments.as_object());
        read(&mut input);
        let lead = "MCP error -32602: Input validation error: Invalid arguments for tool tool: ";
        input.accept().err().unwrap_or_default().replace(lead, "")
    }

    #[test]
    fn every_field_is_reported_in_schema_order_in_the_words_of_the_reference() {
        let arguments = json!({"path": "", "recursive": 1, "max_entries": "5", "offset": 1.5});
        let all = said(arguments, |input| {
            input.text("path");
            input.flag("recursive");
            input.whole("max_entries", true, Some(10_000));
            input.whole("offset", false, None);
        });
        assert_eq!(
            all,
            "Too small: expected string to have >=1 characters at path\nInvalid input: expected boolean, received number at recursive\nInvalid input: expected number, received string at max_entries\nInvalid input: expected int, received number at offset"
        );
    }
    #[test]
    fn an_optional_string_may_be_absent_or_empty_and_nothing_else() {
        let wrong = said(json!({"pattern": "", "query": 5, "third": null}), |input| {
            assert_eq!(input.maybe("pattern"), Some(""));
            assert_eq!(input.maybe("absent"), None);
            assert_eq!(input.maybe("query"), None);
            assert_eq!(input.maybe("third"), None);
        });
        assert_eq!(
            wrong,
            "Invalid input: expected string, received number at query\nInvalid input: expected string, received null at third"
        );
    }
    #[test]
    fn numbers_are_whole_exact_and_within_their_bounds() {
        let cases: [(Value, bool, Option<u64>, &str); 12] = [
            (json!(0), false, None, ""),
            (json!(-0.0), false, None, ""),
            (json!(1e3), true, Some(1000), ""),
            (
                json!(0),
                true,
                None,
                "Too small: expected number to be >0 at n",
            ),
            (
                json!(-1),
                false,
                None,
                "Too small: expected number to be >=0 at n",
            ),
            (
                json!(1001),
                true,
                Some(1000),
                "Too big: expected number to be <=1000 at n",
            ),
            (
                json!(0.5),
                true,
                Some(1000),
                "Invalid input: expected int, received number at n",
            ),
            (
                json!(9007199254740992u64),
                false,
                None,
                "Too big: expected int to be <=9007199254740991 at n",
            ),
            (
                json!(9007199254740992u64),
                true,
                Some(64),
                "Too big: expected int to be <=9007199254740991 at n\nToo big: expected number to be <=64 at n",
            ),
            (
                json!(-9007199254740992i64),
                false,
                None,
                "Too small: expected int to be >=-9007199254740991 at n\nToo small: expected number to be >=0 at n",
            ),
            (
                json!(null),
                false,
                None,
                "Invalid input: expected number, received null at n",
            ),
            (
                json!([1]),
                false,
                None,
                "Invalid input: expected number, received array at n",
            ),
        ];
        for (value, positive, most, expected) in cases {
            let shown = value.to_string();
            let text = said(json!({ "n": value }), |input| {
                input.whole("n", positive, most);
            });
            assert_eq!(text, expected, "{shown}");
        }
    }
    #[test]
    fn a_required_string_may_be_empty_and_nothing_else() {
        let wrong = said(json!({"data": "", "other": 5}), |input| {
            assert_eq!(input.any("data"), "");
            assert_eq!(input.any("other"), "");
            assert_eq!(input.any("absent"), "");
        });
        assert_eq!(
            wrong,
            "Invalid input: expected string, received number at other\nInvalid input: expected string, received undefined at absent"
        );
    }
    #[test]
    fn absent_arguments_are_one_mistake_and_unknown_keys_are_none() {
        let mut input = Input::new("file_stat", None);
        assert_eq!(input.text("path"), "");
        assert_eq!(
            input.accept().unwrap_err(),
            "MCP error -32602: Input validation error: Invalid arguments for tool file_stat: Invalid input: expected object, received undefined"
        );
        let fine = said(
            json!({"path": "a", "encoding": "base64", "extra": true}),
            |input| {
                assert_eq!(input.text("path"), "a");
                assert_eq!(input.choice("encoding", &["utf8", "base64"]), 1);
                assert_eq!(input.choice("absent", &["utf8", "base64"]), 0);
                assert!(!input.flag("absent"));
                assert_eq!(input.whole("absent", true, None), None);
            },
        );
        assert_eq!(fine, "");
        let wrong = said(
            json!({"encoding": 1, "other": "hex", "flag": "yes", "path": ["a"]}),
            |input| {
                input.choice("encoding", &["utf8", "base64"]);
                input.choice("other", &["utf8", "base64"]);
                input.flag("flag");
                input.text("path");
                input.text("absent");
            },
        );
        assert_eq!(
            wrong,
            "Invalid option: expected one of \"utf8\"|\"base64\" at encoding\nInvalid option: expected one of \"utf8\"|\"base64\" at other\nInvalid input: expected boolean, received string at flag\nInvalid input: expected string, received array at path\nInvalid input: expected string, received undefined at absent"
        );
    }
}
