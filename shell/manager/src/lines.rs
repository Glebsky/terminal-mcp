//! Pipe chunks into whole lines, as desktop/src/main/line-buffer.ts does it (SPEC-012 FR-2).
//! Chunks, UTF-8 characters and lines may end anywhere.

use crate::js;

/// A line longer than this without a newline is passed on as it is instead of growing forever.
pub const MAX_PENDING_UNITS: usize = 65_536;
/// A control frame longer than this, prefix included, is dropped through its newline.
pub const MAX_CONTROL_FRAME_UNITS: usize = 2 * 1024 * 1024;

/// Decodes UTF-8 that arrives in pieces; a character split between two pieces is kept for the next one.
#[derive(Default)]
pub struct Utf8Stream {
    tail: Vec<u8>,
}

impl Utf8Stream {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        let mut all = std::mem::take(&mut self.tail);
        all.extend_from_slice(bytes);
        let mut out = String::with_capacity(all.len());
        let mut rest = all.as_slice();
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    break;
                }
                Err(error) => {
                    let (good, bad) = rest.split_at(error.valid_up_to());
                    out.push_str(std::str::from_utf8(good).unwrap_or_default());
                    match error.error_len() {
                        Some(skip) => {
                            out.push('\u{FFFD}');
                            rest = &bad[skip..];
                        }
                        None => {
                            self.tail = bad.to_vec();
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    /// What is left when the pipe closes in the middle of a character.
    pub fn finish(&mut self) -> String {
        if std::mem::take(&mut self.tail).is_empty() {
            String::new()
        } else {
            "\u{FFFD}".to_owned()
        }
    }
}

/// `emit` receives only complete lines: all complete lines of one chunk at once, with their newlines.
/// The unfinished tail waits for the next chunk.
pub struct LineBuffer {
    framed_prefix: Option<&'static str>,
    pending: String,
    pending_units: usize,
    dropping_frame: bool,
}

impl LineBuffer {
    pub fn new(framed_prefix: Option<&'static str>) -> Self {
        Self {
            framed_prefix,
            pending: String::new(),
            pending_units: 0,
            dropping_frame: false,
        }
    }

    pub fn push(&mut self, mut chunk: &str, emit: &mut dyn FnMut(&str)) {
        if self.dropping_frame {
            let Some(end) = chunk.find('\n') else { return };
            chunk = &chunk[end + 1..];
            self.dropping_frame = false;
        }
        let Some(cut) = chunk.rfind('\n') else {
            self.pending.push_str(chunk);
            self.pending_units += js::len(chunk);
            if self
                .framed_prefix
                .is_some_and(|prefix| self.pending.starts_with(prefix))
            {
                // A protocol record is never split into two log lines. One over the limit is dropped.
                if self.pending_units > MAX_CONTROL_FRAME_UNITS {
                    self.dropping_frame = true;
                    self.pending.clear();
                    self.pending_units = 0;
                }
            } else if self.pending_units > MAX_PENDING_UNITS {
                self.flush(emit);
            }
            return;
        };
        let mut text = std::mem::take(&mut self.pending);
        text.push_str(&chunk[..=cut]);
        self.pending.push_str(&chunk[cut + 1..]);
        self.pending_units = js::len(&self.pending);
        emit(&text);
    }

    /// Passes on whatever is left, such as a last line without a newline.
    pub fn flush(&mut self, emit: &mut dyn FnMut(&str)) {
        if self.pending.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.pending);
        self.pending_units = 0;
        emit(&text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(prefix: Option<&'static str>, chunks: &[&str]) -> Vec<String> {
        let mut seen = Vec::new();
        let mut lines = LineBuffer::new(prefix);
        for chunk in chunks {
            lines.push(chunk, &mut |text| seen.push(text.to_owned()));
        }
        lines.flush(&mut |text| seen.push(text.to_owned()));
        seen
    }

    #[test]
    fn a_character_split_between_chunks_is_decoded_once() {
        let bytes = "\u{44F}\u{1F600}".as_bytes();
        let mut stream = Utf8Stream::default();
        let mut text = String::new();
        for byte in bytes {
            text.push_str(&stream.push(&[*byte]));
        }
        assert_eq!(text, "\u{44F}\u{1F600}");
        assert_eq!(stream.finish(), "");
    }

    #[test]
    fn bad_bytes_become_the_replacement_character() {
        let mut stream = Utf8Stream::default();
        assert_eq!(stream.push(b"a\xFFb\xD1"), "a\u{FFFD}b");
        assert_eq!(stream.finish(), "\u{FFFD}");
    }

    #[test]
    fn whole_lines_of_a_chunk_come_together_and_the_tail_waits() {
        assert_eq!(
            feed(None, &["a\nb\nc", "d\n", "e"]),
            ["a\nb\n", "cd\n", "e"]
        );
    }

    #[test]
    fn a_long_line_without_a_newline_is_passed_on() {
        let long = "x".repeat(MAX_PENDING_UNITS + 1);
        assert_eq!(
            feed(Some("[CTL] "), &[&long, "y\n"]),
            [long.clone(), "y\n".to_owned()]
        );
    }

    #[test]
    fn a_frame_under_the_limit_is_kept_whole() {
        let part = format!("[CTL] {}", "x".repeat(MAX_PENDING_UNITS * 2));
        assert_eq!(
            feed(Some("[CTL] "), &[&part, "end\n"]),
            [format!("{part}end\n")]
        );
    }

    #[test]
    fn a_frame_over_the_limit_is_dropped_through_its_newline() {
        let part = format!("[CTL] {}", "x".repeat(MAX_CONTROL_FRAME_UNITS));
        assert_eq!(
            feed(Some("[CTL] "), &[&part, "tail", "more\nnext\n"]),
            ["next\n"]
        );
    }

    #[test]
    fn the_limit_is_counted_in_utf16_units() {
        // 1.2 Mi Cyrillic letters are 2.4 MiB of UTF-8 and stay under the limit.
        let part = format!("[CTL] {}", "\u{44F}".repeat(1_258_291));
        assert_eq!(feed(Some("[CTL] "), &[&part, "\n"]).len(), 1);
    }
}
