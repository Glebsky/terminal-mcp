//! Random identifiers and the wall clock of a log entry (SPEC-012 FR-1).

use std::fmt::Write as _;

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    // The system source of randomness does not fail on a running Windows; if it ever does, a key
    // made of the clock would be a lie, so the process stops.
    getrandom::fill(&mut bytes).expect("the system source of random bytes answers");
    bytes
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// `crypto.randomBytes(32).toString("hex")`: the access key of a new settings file.
pub fn hex_key() -> String {
    hex(&random::<32>())
}

/// `crypto.randomUUID()`.
pub fn uuid() -> String {
    let mut bytes = random::<16>();
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let text = hex(&bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &text[..8],
        &text[8..12],
        &text[12..16],
        &text[16..20],
        &text[20..]
    )
}

#[cfg(windows)]
mod clock {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(time: *mut SystemTime);
    }

    pub fn now() -> (u16, u16, u16) {
        let mut time = SystemTime::default();
        // SAFETY: GetLocalTime only fills the SYSTEMTIME it is given, and `time` is one, laid out as C lays it out.
        unsafe { GetLocalTime(&raw mut time) };
        (time.hour, time.minute, time.second)
    }
}

#[cfg(not(windows))]
mod clock {
    pub fn now() -> (u64, u64, u64) {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
    }
}

/// `new Date().toLocaleTimeString("ru-RU", { hour12: false })`: local time as `HH:MM:SS`.
pub fn local_time() -> String {
    let (hour, minute, second) = clock::now();
    format!("{hour:02}:{minute:02}:{second:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_64_hex_digits_and_never_the_same() {
        let key = hex_key();
        assert_eq!(key.len(), 64);
        assert!(
            key.bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_ne!(key, hex_key());
    }

    #[test]
    fn a_uuid_has_version_4_and_the_rfc_variant() {
        let id = uuid();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.iter().map(|part| part.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(parts[2].starts_with('4'));
        assert!(matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'));
    }

    #[test]
    fn the_time_is_two_digits_three_times() {
        let time = local_time();
        assert_eq!(time.len(), 8);
        assert_eq!(time.matches(':').count(), 2);
    }
}
