//! SPEC-022 FR-2: a secret kept in the Windows Credential Manager, under a name, for the current
//! Windows user. The server asks it for the keys of the owner's model providers, so that no key is
//! ever written to a settings file, a state file, a log or an answer.
//!
//! A name that holds nothing is not an error: [`read`] answers `None` and [`delete`] succeeds.

use std::io;

/// The most bytes the Credential Manager keeps in one secret.
pub const MOST_BYTES: usize = 2560;

/// Keeps `secret` under `target`, replacing what was kept there.
pub fn write(target: &str, secret: &str) -> io::Result<()> {
    if secret.is_empty() || secret.len() > MOST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a secret is 1 to 2560 bytes",
        ));
    }
    sys::write(target, secret)
}

/// What is kept under `target`, if anything.
pub fn read(target: &str) -> io::Result<Option<String>> {
    sys::read(target)
}

/// Forgets what is kept under `target`.
pub fn delete(target: &str) -> io::Result<()> {
    sys::delete(target)
}

#[cfg(windows)]
mod sys {
    use std::io;
    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME};
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };

    fn wide(text: &str) -> io::Result<Vec<u16>> {
        if text.is_empty() || text.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a name is text without a zero",
            ));
        }
        Ok(text.encode_utf16().chain(Some(0)).collect())
    }

    pub fn write(target: &str, secret: &str) -> io::Result<()> {
        let mut name = wide(target)?;
        let mut bytes = secret.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: std::ptr::null_mut(),
        };
        // SAFETY: `credential` points at buffers that live for this call; Windows copies them.
        let done = unsafe { CredWriteW(&credential, 0) };
        bytes.fill(0);
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn read(target: &str) -> io::Result<Option<String>> {
        let name = wide(target)?;
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `name` ends with a zero; on success Windows gives one buffer, freed below.
        let done = unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) };
        if done == 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        // SAFETY: Windows wrote a credential whose blob has `CredentialBlobSize` bytes; both stay
        // until `CredFree`, and the bytes are copied before it.
        let bytes = unsafe {
            let credential = &*found;
            if credential.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                )
                .to_vec()
            }
        };
        // SAFETY: `found` came from `CredReadW` and is freed once, here.
        unsafe { CredFree(found.cast()) };
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
    }

    pub fn delete(target: &str) -> io::Result<()> {
        let name = wide(target)?;
        // SAFETY: `name` ends with a zero.
        let done = unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if done == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NOT_FOUND as i32) {
                return Err(error);
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod sys {
    use std::io;

    fn none<T>() -> io::Result<T> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the Credential Manager needs Windows",
        ))
    }
    pub fn write(_: &str, _: &str) -> io::Result<()> {
        none()
    }
    pub fn read(_: &str) -> io::Result<Option<String>> {
        none()
    }
    pub fn delete(_: &str) -> io::Result<()> {
        none()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_kept_replaced_and_forgotten() {
        let target = format!("mcp-terminal-test:credential:{}", std::process::id());
        assert_eq!(read(&target).unwrap(), None);
        write(&target, "first-ключ").unwrap();
        assert_eq!(read(&target).unwrap().as_deref(), Some("first-ключ"));
        write(&target, "second").unwrap();
        assert_eq!(read(&target).unwrap().as_deref(), Some("second"));
        delete(&target).unwrap();
        assert_eq!(read(&target).unwrap(), None);
        // Forgetting what is not there is no error.
        delete(&target).unwrap();
    }

    #[test]
    fn an_empty_or_too_long_secret_is_refused() {
        assert!(write("mcp-terminal-test:credential:bad", "").is_err());
        assert!(
            write(
                "mcp-terminal-test:credential:bad",
                &"x".repeat(MOST_BYTES + 1)
            )
            .is_err()
        );
    }
}
