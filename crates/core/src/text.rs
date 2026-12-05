//! Text rules shared by the tools: what JavaScript calls white space, chunk edges that keep UTF-8
//! characters whole, base64, and the time format of the reference.

/// `\s` in a JavaScript pattern, which is also what `String.prototype.trim` removes.
pub fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

pub fn is_continuation(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

/// Length of the UTF-8 sequence started by a lead byte (1 for ASCII and malformed bytes).
pub fn sequence_len(byte: u8) -> usize {
    if byte & 0xe0 == 0xc0 {
        2
    } else if byte & 0xf0 == 0xe0 {
        3
    } else if byte & 0xf8 == 0xf0 {
        4
    } else {
        1
    }
}

/// Which part of `bytes` a UTF-8 read returns (SPEC-005 FR-5). `bytes` is a window around the request:
/// the request starts `lead` bytes into it and asks for `wanted` bytes. A start inside a character moves
/// back to its first byte; an end inside a character moves back before it; a piece too short for one
/// character grows to hold it.
pub fn utf8_slice(bytes: &[u8], lead: usize, wanted: usize) -> (usize, usize) {
    let len = bytes.len();
    let mut start = lead.min(len);
    if start < len && is_continuation(bytes[start]) {
        let mut first = start;
        while first > 0 && is_continuation(bytes[first]) {
            first -= 1;
        }
        if !is_continuation(bytes[first]) && first + sequence_len(bytes[first]) > start {
            start = first;
        }
    }
    let mut end = start.saturating_add(wanted).min(len);
    if end < len && end > start && is_continuation(bytes[end]) {
        let mut first = end - 1;
        while first > start && is_continuation(bytes[first]) {
            first -= 1;
        }
        let char_end = first + sequence_len(bytes[first]);
        if !is_continuation(bytes[first]) && char_end > end {
            end = if first > start {
                first
            } else {
                char_end.min(len)
            };
        }
    }
    (start, end)
}

/// Standard base64 with padding, as `Buffer.toString("base64")` writes it.
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let bits = (u32::from(group[0]) << 16)
            | (u32::from(*group.get(1).unwrap_or(&0)) << 8)
            | u32::from(*group.get(2).unwrap_or(&0));
        for place in 0..4 {
            if place <= group.len() {
                out.push(ALPHABET[(bits >> (18 - 6 * place) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Base64 as `Buffer.from(text, "base64")` of the reference reads it: both alphabets, everything
/// else passed over, and the first `=` ends the data. Node looks at the low byte of a UTF-16 unit
/// only, so a letter outside Latin-1 counts as the Latin letter that has this byte.
pub fn base64_lenient(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 2);
    let (mut held, mut bits) = (0u32, 0u32);
    for unit in text.encode_utf16() {
        let value = match (unit & 0xff) as u8 {
            b'=' => break,
            byte @ b'A'..=b'Z' => byte - b'A',
            byte @ b'a'..=b'z' => byte - b'a' + 26,
            byte @ b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        // At most 12 bits are held: up to 6 that are left over and the 6 of this letter.
        held = (held << 6 | u32::from(value)) & 0xfff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    out
}

/// A file time as Node reports it: `new Date(Math.round(sec * 1e3 + nsec / 1e6)).toISOString()`.
/// The arithmetic is done in the same floating point steps, so the last digit agrees with the reference.
pub fn iso_time(sec: i64, nsec: u32) -> String {
    iso_from_ms(((sec as f64) * 1e3 + f64::from(nsec) / 1e6 + 0.5).floor() as i64)
}

/// Milliseconds since 1970 as `Date.prototype.toISOString` writes them.
pub fn iso_from_ms(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Days to a calendar date, counting from 1 March so that a leap day ends its year.
    let z = days + 719_468;
    let (era, day_of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `file_read` in UTF-8 over bytes in memory: (offset actually used, bytes returned).
    fn read(file: &[u8], offset: usize, wanted: usize) -> (usize, &[u8]) {
        if offset >= file.len() {
            return (offset, &[]);
        }
        let lead = offset.min(3);
        let from = offset - lead;
        let window = &file[from..file.len().min(from + lead + wanted + 3)];
        let (start, end) = utf8_slice(window, lead, wanted);
        (from + start, &window[start..end])
    }

    #[test]
    fn a_chunk_never_splits_a_character_and_the_chunks_add_up_to_the_file() {
        let file = "A€😀БZ и ещё 🇺🇦 text".as_bytes();
        assert_eq!(read(file, 2, 1), (1, "€".as_bytes())); // Inside a character: back to its first byte.
        assert_eq!(read(file, 0, 2), (0, "A".as_bytes())); // The end inside a character: back before it.
        assert_eq!(read(file, 5, 2), (4, "😀".as_bytes())); // Too short for one character: grow to hold it.
        assert_eq!(read(file, file.len(), 1), (file.len(), &[][..]));
        for wanted in 1..9 {
            let mut whole = Vec::new();
            let mut offset = 0;
            while offset < file.len() {
                let (from, bytes) = read(file, offset, wanted);
                assert_eq!(
                    from, offset,
                    "a continued read starts where the last one ended"
                );
                assert!(std::str::from_utf8(bytes).is_ok() && !bytes.is_empty());
                whole.extend_from_slice(bytes);
                offset = from + bytes.len();
            }
            assert_eq!(whole, file);
        }
    }
    #[test]
    fn malformed_bytes_are_returned_as_they_are() {
        let file = [0x41, 0xe2, 0x82, 0x42, 0xf0, 0x9f, 0x98, 0x43, 0xff, 0x80];
        assert_eq!(read(&file, 2, 3), (1, &file[1..4]));
        assert_eq!(read(&file, 9, 4), (9, &file[9..]));
        assert_eq!(read(&[0x80, 0x80, 0x80], 1, 1), (1, &[0x80][..]));
    }
    #[test]
    fn base64_is_the_padded_standard_alphabet() {
        for (bytes, expected) in [
            (&b""[..], ""),
            (b"a", "YQ=="),
            (b"ab", "YWI="),
            (b"abc", "YWJj"),
            (&[0xff, 0x80], "/4A="),
            (&[0x00, 0xff, 0x80, 0x41], "AP+AQQ=="),
        ] {
            assert_eq!(base64(bytes), expected);
        }
    }
    #[test]
    fn base64_is_read_as_leniently_as_node_reads_it() {
        let cases: [(&str, &[u8]); 9] = [
            ("AP+AQQ==", &[0x00, 0xff, 0x80, 0x41]),
            ("AP-AQQ", &[0x00, 0xff, 0x80, 0x41]),
            (" AP+A QQ==\n", &[0x00, 0xff, 0x80, 0x41]),
            ("QQ==QUJD", b"A"),
            ("=QUJD", b""),
            ("QUJ\u{141}", &[0x41, 0x42, 0x40]),
            ("@@not base64!!", &[0x9e, 0x8b, 0x5b, 0x6a, 0xc7, 0xba]),
            ("Q", b""),
            ("", b""),
        ];
        for (text, bytes) in cases {
            assert_eq!(base64_lenient(text), bytes, "{text:?}");
        }
        // What `base64` writes is read back whole.
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_lenient(&base64(&all)), all);
    }
    #[test]
    fn file_times_round_to_the_millisecond_as_the_reference_does() {
        assert_eq!(iso_time(1_700_000_000, 0), "2023-11-14T22:13:20.000Z");
        assert_eq!(
            iso_time(1_700_000_000, 123_456_700),
            "2023-11-14T22:13:20.123Z"
        );
        assert_eq!(iso_time(0, 999_500_000), "1970-01-01T00:00:01.000Z");
        assert_eq!(
            iso_time(951_782_399, 999_400_000),
            "2000-02-28T23:59:59.999Z"
        );
        assert_eq!(iso_time(951_782_400, 0), "2000-02-29T00:00:00.000Z");
        assert_eq!(iso_time(-1, 0), "1969-12-31T23:59:59.000Z");
        assert_eq!(iso_from_ms(1_796_194_935_443), "2026-12-02T07:02:15.443Z");
    }
    #[test]
    fn white_space_is_what_javascript_trims() {
        assert_eq!(" \t\u{feff}a b\u{a0}\n".trim_matches(js_space), "a b");
        assert!(!js_space('\u{85}') && !js_space('\u{200b}'));
    }
}
