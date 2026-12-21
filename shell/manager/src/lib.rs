//! The server manager of the shell (SPEC-012): starts the MCP server as a separate process, follows it
//! by contracts/control.md and keeps its settings file. The reference of every rule here is
//! desktop/src/main/server-manager.ts; tests/shell runs both against the same cases.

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
