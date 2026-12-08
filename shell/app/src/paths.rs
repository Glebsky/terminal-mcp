//! Where the pilot keeps its settings and where it finds the server it starts (SPEC-012, the pilot's
//! profile). The working Electron application, its folder and its MCP_TERMINAL_ENV_PATH are never read.

use mcp_shell_manager::Engine;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

const PORTABLE_FOLDER: &str = "MCP Terminal Data";

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The same path without the `\\?\` prefix Windows APIs give back. Node fails on such a path of its
/// script (`EISDIR: lstat 'C:'`), and the window's log should show a path a person can paste.
fn plain(path: &Path) -> PathBuf {
    let shown = path.to_string_lossy();
    if let Some(share) = shown.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{share}"));
    }
    match shown.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path.to_path_buf(),
    }
}

fn program_folder() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

/// The folder of `.env`: the one a test names, else `MCP Terminal Data` beside a portable program,
/// else the pilot's own folder in the user's profile.
pub fn config_folder(app: &AppHandle) -> String {
    if let Some(named) = std::env::var_os("MCP_SHELL_CONFIG_DIR").filter(|named| !named.is_empty())
    {
        return text(Path::new(&named));
    }
    if let Some(portable) = program_folder()
        .map(|folder| folder.join(PORTABLE_FOLDER))
        .filter(|folder| folder.is_dir())
    {
        return text(&portable);
    }
    let profile = app
        .path()
        .app_config_dir()
        .unwrap_or_else(|_| program_folder().unwrap_or_default().join(PORTABLE_FOLDER));
    text(&profile.join("config"))
}

/// The repository this program was built from. Used only by a debug build that has no server beside it.
fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// `node.exe` by its full path from the folders of PATH. The working folder is never searched.
fn node_on_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join("node.exe"))
        .find(|node| node.is_file())
}

fn named(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Whether the Rust server was asked for: `--engine=rust` or `MCP_SHELL_ENGINE=rust`. TS is the default.
fn rust_chosen() -> bool {
    std::env::args().any(|argument| argument == "--engine=rust")
        || std::env::var("MCP_SHELL_ENGINE").is_ok_and(|engine| engine == "rust")
}

/// The server to start and one line about it for the window's log.
pub fn engine(app: &AppHandle) -> (Engine, String) {
    // A delivery carries its server in `server\` among its resources.
    let shipped = app
        .path()
        .resource_dir()
        .map(|resources| plain(&resources).join("server"))
        .ok()
        .filter(|server| server.is_dir());
    let version = app.package_info().version.to_string();
    if rust_chosen() {
        let program = named("MCP_SHELL_SERVER")
            .or_else(|| {
                shipped
                    .as_ref()
                    .map(|server| server.join("mcp-terminal-server.exe"))
            })
            .unwrap_or_else(|| {
                repository()
                    .join("target")
                    .join("debug")
                    .join("mcp-terminal-server.exe")
            });
        let line = format!("Server: Rust, {} (shell {version})", program.display());
        return (Engine::Native { program }, line);
    }
    let project = named("MCP_SHELL_PROJECT")
        .or_else(|| shipped.clone())
        .unwrap_or_else(repository);
    let node = named("MCP_SHELL_NODE")
        .or_else(|| {
            shipped
                .as_ref()
                .map(|server| server.join("node.exe"))
                .filter(|node| node.is_file())
        })
        .or_else(|| {
            if cfg!(debug_assertions) {
                node_on_path()
            } else {
                None
            }
        })
        .unwrap_or_else(|| project.join("node.exe"));
    let line = format!(
        "Server: TS on {}, {} (shell {version})",
        node.display(),
        project.display()
    );
    (
        Engine::Node {
            node,
            project: text(&project),
        },
        line,
    )
}

#[cfg(test)]
mod tests {
    use super::plain;
    use std::path::Path;

    #[test]
    fn the_verbatim_prefix_is_dropped_and_nothing_else_changes() {
        let shown = |path: &str| plain(Path::new(path)).to_string_lossy().into_owned();
        assert_eq!(shown(r"\\?\C:\App Folder\server"), r"C:\App Folder\server");
        assert_eq!(shown(r"\\?\UNC\host\share\app"), r"\\host\share\app");
        assert_eq!(shown(r"C:\App\server"), r"C:\App\server");
        assert_eq!(shown(r"\\host\share\app"), r"\\host\share\app");
    }
}
