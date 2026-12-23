//! The server manager of the shell (SPEC-012): starts the MCP server as a separate process, follows it
//! by contracts/control.md and keeps its settings file. The recorded answers of the old manager
//! (tests/shell/golden) are the reference of every rule here; tests/shell holds this crate to them.

pub mod config;
pub mod dotenv;
mod ids;
pub mod js;
pub mod lines;
pub mod manager;
pub mod output;
pub mod rooms;
pub mod winpath;

pub use config::Profile;
pub use manager::{Engine, Manager, Outcome, Sink, system_program};
pub use output::LogEntry;

/// A fresh access key, as the window's "generate" button gives one.
pub fn new_key() -> String {
    ids::hex_key()
}
