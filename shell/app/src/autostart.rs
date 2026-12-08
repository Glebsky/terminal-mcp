//! Start with Windows, off unless the owner turns it on. Only the pilot's own value is ever read,
//! written or removed; the value of the working application is another name (SPEC-012 FR-7).

#[cfg(windows)]
mod run_key {
    use windows_registry::CURRENT_USER;

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    pub const VALUE: &str = "MCP Terminal Shell (pilot)";

    pub fn enabled() -> bool {
        CURRENT_USER
            .open(KEY)
            .and_then(|key| key.get_string(VALUE))
            .is_ok()
    }

    pub fn set(enabled: bool) -> Result<(), String> {
        let key = CURRENT_USER
            .create(KEY)
            .map_err(|error| error.to_string())?;
        if enabled {
            let program = std::env::current_exe().map_err(|error| error.to_string())?;
            key.set_string(VALUE, format!("\"{}\"", program.display()))
                .map_err(|error| error.to_string())
        } else if key.get_string(VALUE).is_ok() {
            key.remove_value(VALUE).map_err(|error| error.to_string())
        } else {
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod run_key {
    pub fn enabled() -> bool {
        false
    }

    pub fn set(_enabled: bool) -> Result<(), String> {
        Err("Start with the system is available on Windows only".to_owned())
    }
}

pub use run_key::{enabled, set};
