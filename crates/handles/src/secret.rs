//! SPEC-015, third slice: a secret of the settings file sealed with DPAPI for the current Windows
//! user on this computer, written as `dpapi:v1:<base64>`. Another user or another computer cannot
//! open it; that is a refusal, never a fallback to plain text.

use base64::Engine;
use std::io;

pub const PREFIX: &str = "dpapi:v1:";
/// Binds a sealed value to this use, so a DPAPI blob made for something else does not open here.
const ENTROPY: &[u8] = b"MCP Terminal settings secret v1";

pub fn is_sealed(value: &str) -> bool {
    value.starts_with(PREFIX)
}

/// `plain` sealed for the current user.
pub fn seal(plain: &str) -> io::Result<String> {
    let sealed = sys::protect(plain.as_bytes())?;
    Ok(format!(
        "{PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(sealed)
    ))
}

/// The plain text of `value`; a value that is not sealed is returned as it is.
pub fn open(value: &str) -> io::Result<String> {
    let Some(body) = value.strip_prefix(PREFIX) else {
        return Ok(value.to_owned());
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not base64"))?;
    let plain = sys::unprotect(&bytes)?;
    String::from_utf8(plain).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
}

#[cfg(windows)]
mod sys {
    use super::ENTROPY;
    use std::io;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr().cast_mut(),
        }
    }

    /// The bytes Windows allocated for `out`, copied and then freed.
    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        // SAFETY: Windows wrote `cbData` bytes at `pbData` for this call and they stay until freed.
        let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        // SAFETY: `pbData` was allocated by DPAPI with LocalAlloc and is freed once, here.
        unsafe { LocalFree(out.pbData.cast()) };
        bytes
    }

    pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
        let (input, entropy) = (blob(data), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: the input blobs point at slices that live for the call; DPAPI only reads them,
        // and writes `out`, which is a valid place for it.
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(take(out))
    }

    pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
        let (input, entropy) = (blob(data), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: as in `protect`; the description is not asked for.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(take(out))
    }
}

#[cfg(not(windows))]
mod sys {
    use std::io;
    pub fn protect(_: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "DPAPI needs Windows",
        ))
    }
    pub fn unprotect(_: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "DPAPI needs Windows",
        ))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_value_opens_for_the_same_user_and_a_broken_one_does_not() {
        let sealed = seal("s3cret value").unwrap();
        assert!(is_sealed(&sealed) && !sealed.contains("s3cret"));
        assert_eq!(open(&sealed).unwrap(), "s3cret value");
        assert_eq!(open("plain").unwrap(), "plain");
        assert!(open("dpapi:v1:AAAA").is_err());
    }
}
