//! SPEC-013, second slice: what a write would change, for the approval card. A unified diff of at most
//! 120 lines and 16 KiB with the full counts; for a file over 1 MiB or a binary one only the sizes.
//! The text is masked like the summary and never goes to the audit. The fingerprint of what was
//! shown is checked again before the write, so an approval never applies to other bytes.
use base64::Engine;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};

const INPUT_MOST: usize = 1024 * 1024;
const LINES_MOST: usize = 120;
const BYTES_MOST: usize = 16 * 1024;

/// The diff for the card, and the fingerprint of the file as it was shown.
pub struct Preview {
    pub diff: Value,
    pub fingerprint: Option<String>,
}

fn fingerprint(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|t| !t.contains('\0'))
}

fn replaced(before: &str, find: &str, with: &str, every: bool) -> Option<String> {
    if find.is_empty() || !before.contains(find) {
        return None;
    }
    Some(if every {
        before.replace(find, with)
    } else {
        before.replacen(find, with, 1)
    })
}

/// The file after the call, as the call says; `None` when it cannot be told (it will fail anyway).
fn after(
    tool: &str,
    args: &Map<String, Value>,
    before: &[u8],
    source: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let get = |key: &str| args.get(key).and_then(Value::as_str);
    match tool {
        mcp_terminal_core::FILE_WRITE => {
            let data = get("data")?;
            let data = if get("encoding") == Some("base64") {
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .ok()?
            } else {
                data.as_bytes().to_vec()
            };
            if args.get("append").and_then(Value::as_bool) == Some(true) {
                Some([before, &data].concat())
            } else {
                Some(data)
            }
        }
        mcp_terminal_core::FILE_REPLACE => {
            let mut now = text(before)?.to_owned();
            if let Some(edits) = args.get("edits").and_then(Value::as_array) {
                for edit in edits {
                    let find = edit["target"].as_str()?;
                    let with = edit["replacement"].as_str()?;
                    let every = edit["allow_multiple"].as_bool() == Some(true);
                    now = replaced(&now, find, with, every)?;
                }
            } else {
                let every = args.get("allow_multiple").and_then(Value::as_bool) == Some(true);
                now = replaced(&now, get("target")?, get("replacement")?, every)?;
            }
            Some(now.into_bytes())
        }
        crate::files::FILE_COPY => source.map(<[u8]>::to_vec),
        _ => None,
    }
}

/// The preview of `tool` on the file `target`, which holds `before`. `source` is the file a copy
/// would bring. `mask` hides secrets as in the summary.
pub fn of(
    tool: &str,
    args: &Map<String, Value>,
    before: &[u8],
    source: Option<&[u8]>,
    mask: impl Fn(&str) -> String,
) -> Preview {
    // A copy is not checked again (SPEC-016 has no fingerprint for it).
    let fingerprint = (tool != crate::files::FILE_COPY).then(|| fingerprint(before));
    let Some(next) = after(tool, args, before, source) else {
        return Preview {
            diff: json!({ "unavailable": "unknown", "before_bytes": before.len() }),
            fingerprint,
        };
    };
    Preview {
        diff: unified(before, &next, mask),
        fingerprint,
    }
}

/// SPEC-013 and SPEC-014: the bounded, masked line diff of two versions of a file.
pub fn unified(before: &[u8], next: &[u8], mask: impl Fn(&str) -> String) -> Value {
    if before.len() > INPUT_MOST || next.len() > INPUT_MOST {
        return json!({ "unavailable": "too_large", "before_bytes": before.len(), "after_bytes": next.len() });
    }
    let (Some(old), Some(new)) = (text(before), text(next)) else {
        return json!({ "unavailable": "binary", "before_bytes": before.len(), "after_bytes": next.len() });
    };
    let diff = TextDiff::from_lines(old, new);
    let (mut added, mut removed) = (0u64, 0u64);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let full = mask(
        &diff
            .unified_diff()
            .context_radius(3)
            .header("before", "after")
            .to_string(),
    );
    let mut shown = String::new();
    let mut truncated = false;
    for (n, line) in full.split_inclusive('\n').enumerate() {
        if n >= LINES_MOST || shown.len() + line.len() > BYTES_MOST {
            truncated = true;
            break;
        }
        shown.push_str(line);
    }
    json!({ "added": added, "removed": removed, "text": shown, "truncated": truncated })
}

/// The preview from the files themselves: `target` is the file that changes, `source` the file a copy
/// brings. A file over 1 MiB is not read whole: only its size and, for a write, its fingerprint.
pub fn load(
    tool: &str,
    args: &Map<String, Value>,
    target: &str,
    source: Option<&str>,
    mask: impl Fn(&str) -> String,
) -> Preview {
    use std::io::Read;
    let size = |path: &str| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let large = |path: &str| size(path) > INPUT_MOST as u64;
    if large(target) || source.is_some_and(large) {
        let fingerprint = (tool != crate::files::FILE_COPY)
            .then(|| {
                let mut file = std::fs::File::open(target).ok()?;
                let mut hasher = Sha256::new();
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let n = file.read(&mut buf).ok()?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                Some(
                    hasher
                        .finalize()
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect(),
                )
            })
            .flatten();
        let mut diff = json!({ "unavailable": "too_large", "before_bytes": size(target) });
        if let Some(source) = source {
            diff["after_bytes"] = json!(size(source));
        }
        return Preview { diff, fingerprint };
    }
    let Ok(before) = std::fs::read(target) else {
        return Preview {
            diff: json!({ "unavailable": "unknown" }),
            fingerprint: None,
        };
    };
    let brought = source.and_then(|s| std::fs::read(s).ok());
    of(tool, args, &before, brought.as_deref(), mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replace_shows_its_lines_and_counts() {
        let args = json!({ "target": "b", "replacement": "B" });
        let preview = of(
            mcp_terminal_core::FILE_REPLACE,
            args.as_object().unwrap(),
            b"a\nb\nc\n",
            None,
            str::to_owned,
        );
        assert_eq!(preview.diff["added"], 1);
        assert_eq!(preview.diff["removed"], 1);
        assert!(preview.diff["text"].as_str().unwrap().contains("-b\n+B\n"));
        assert!(preview.fingerprint.is_some());
    }

    #[test]
    fn a_binary_file_shows_only_sizes() {
        let args = json!({ "data": "x" });
        let preview = of(
            mcp_terminal_core::FILE_WRITE,
            args.as_object().unwrap(),
            b"\0\x01",
            None,
            str::to_owned,
        );
        assert_eq!(preview.diff["unavailable"], "binary");
        assert!(preview.diff.get("text").is_none());
    }
}
