//! `pageText` of `src/utils/text.ts` (SPEC-011 R4b, FR-5): UTF-16 offsets, a byte cap, no split character.
use mcp_terminal_core::json::Json;

fn high(u: u16) -> bool {
    (0xd800..=0xdbff).contains(&u)
}
fn low(u: u16) -> bool {
    (0xdc00..=0xdfff).contains(&u)
}

/// The fields of one page, in the order of the reference.
pub fn page_text(
    text: &str,
    offset: u64,
    length: Option<u64>,
    max_bytes: u64,
) -> Vec<(&'static str, Json)> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let total = units.len();
    let align = |i: usize| {
        if i > 0 && i < total && low(units[i]) && high(units[i - 1]) {
            i - 1
        } else {
            i
        }
    };
    let width = |i: usize| {
        if high(units[i]) && i + 1 < total && low(units[i + 1]) {
            2
        } else {
            1
        }
    };
    let clamp = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
    let start = align(clamp(offset).min(total));
    let mut end = match length {
        None => total,
        Some(l) => align(total.min(start.saturating_add(clamp(l.max(1))))),
    };
    if end <= start && start < total {
        end = start + width(start);
    }
    let mut content = String::from_utf16_lossy(&units[start..end]);
    if content.len() as u64 > max_bytes {
        let mut cut = usize::try_from(max_bytes)
            .unwrap_or(usize::MAX)
            .min(content.len());
        while !content.is_char_boundary(cut) {
            cut -= 1;
        }
        content.truncate(cut);
        if content.is_empty() {
            content = String::from_utf16_lossy(&units[start..start + width(start)]);
        }
    }
    let count = content.encode_utf16().count();
    let stop = start + count;
    let truncated = stop < total;
    let mut fields = vec![
        ("content", Json::Str(content)),
        ("offset", Json::Num(start as u64)),
        ("length", Json::Num(count as u64)),
        ("total_length", Json::Num(total as u64)),
        ("truncated", Json::Bool(truncated)),
    ];
    if truncated {
        fields.push(("next_offset", Json::Num(stop as u64)));
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(fields: Vec<(&'static str, Json)>) -> String {
        Json::Map(fields).pretty(&|t| t.to_owned())
    }

    #[test]
    fn pages_never_split_a_character() {
        // "a😀b": the emoji is two UTF-16 units; a page that would end inside it ends before it.
        let page = shown(page_text("a\u{1F600}b", 0, Some(2), u64::MAX));
        assert!(page.contains("\"content\": \"a\"") && page.contains("\"next_offset\": 1"));
        // Starting inside the pair moves back to its start; a too small length still moves on.
        let page = shown(page_text("a\u{1F600}b", 2, Some(1), u64::MAX));
        assert!(page.contains("\"offset\": 1") && page.contains("\"length\": 2"));
        // Three bytes of Cyrillic fit one letter of two bytes.
        let page = shown(page_text("жж", 0, None, 3));
        assert!(page.contains("\"content\": \"ж\"") && page.contains("\"next_offset\": 1"));
        // A cap smaller than one character still returns that character.
        let page = shown(page_text("\u{1F600}", 0, None, 1));
        assert!(page.contains("\"truncated\": false") && page.contains("\"length\": 2"));
    }
}
