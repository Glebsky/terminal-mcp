//! The window of the shell (SPEC-012): the unchanged React interface in a Tauri 2 window, a tray, one
//! instance, and the commands the bridge calls. The server stays a separate process owned by
//! mcp-shell-manager.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod clients;
mod paths;
mod tray;

use mcp_shell_manager::{LogEntry, Manager, Profile, Sink};
use serde_json::{Map, Value};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use tauri::webview::PageLoadEvent;
use tauri::{
    AppHandle, Emitter, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

/// What the commands and the tray share.
pub struct Shell {
    pub manager: Manager,
    /// Which server is started, for the window's log.
    pub engine_line: String,
    pub quitting: AtomicBool,
}

/// SPEC-021-rooms-2 FR-10: the tray asks the server for the rooms now and then, not for every snapshot.
fn ask_rooms(app: &AppHandle) {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if now.saturating_sub(LAST.load(std::sync::atomic::Ordering::Relaxed)) < 5 {
        return;
    }
    LAST.store(now, std::sync::atomic::Ordering::Relaxed);
    if let Some(shell) = tauri::Manager::try_state::<Shell>(app) {
        shell
            .manager
            .history(&serde_json::json!({ "type": "room:list", "request_id": "tray-rooms" }));
    }
}

/// Passes what the manager reports to the page, under the names the interface listens to.
struct ToWindow {
    app: AppHandle,
}

impl Sink for ToWindow {
    fn status(&self, status: &Value) {
        let _ = self.app.emit("server:status-change", status);
        // The tray belongs to the main thread, and the manager must not wait for it.
        let (app, status) = (self.app.clone(), status.clone());
        let _ = self
            .app
            .run_on_main_thread(move || tray::refresh(&app, &status));
    }

    fn log(&self, entry: &LogEntry) {
        let _ = self.app.emit("log:entry", entry.to_json());
    }

    fn snapshot(&self, snapshot: &Value) {
        let _ = self.app.emit("monitor:snapshot", snapshot);
        ask_rooms(&self.app);
    }

    fn approval(&self, frame: &Value) {
        let _ = self.app.emit("approval:event", frame);
        // A call waits: the window comes up so that the owner sees the card.
        if frame["type"] == "approval:request" {
            let app = self.app.clone();
            let _ = self.app.run_on_main_thread(move || tray::attention(&app));
        }
    }

    fn history(&self, frame: &Value) {
        // The answer to the tray's own question goes to the tray, not to the panel.
        if frame["request_id"] == "tray-rooms" {
            let (app, answer) = (self.app.clone(), frame.clone());
            let _ = self
                .app
                .run_on_main_thread(move || tray::rooms_changed(&app, &answer));
            return;
        }
        let name = if frame["type"] == "token:result" {
            "token:event"
        } else if frame["type"] == "room:result"
            || frame["type"] == "room:changed"
            || frame["type"] == "provider:result"
        {
            "room:event"
        } else {
            "history:event"
        };
        let _ = self.app.emit(name, frame);
    }
}

/// Opens an address in the browser. Only http and https, and nothing a command line could read as
/// more than one argument.
pub fn open(url: &str) {
    let web = url.starts_with("http://") || url.starts_with("https://");
    if !web
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '"')
    {
        return;
    }
    let Some(rundll) = mcp_shell_manager::system_program("rundll32.exe") else {
        return;
    };
    let _ = Command::new(rundll)
        .args(["url.dll,FileProtocolHandler", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

pub fn copy(text: &str) {
    if let Ok(mut clipboard) = arboard::Clipboard::new() {
        let _ = clipboard.set_text(text);
    }
}

#[tauri::command(async)]
fn server_start(shell: State<'_, Shell>) -> Value {
    shell.manager.note(shell.engine_line.clone());
    shell.manager.start().to_json()
}

#[tauri::command(async)]
fn server_stop(shell: State<'_, Shell>) -> Value {
    shell.manager.stop().to_json()
}

#[tauri::command(async)]
fn server_restart(shell: State<'_, Shell>) -> Value {
    shell.manager.restart().to_json()
}

#[tauri::command(async)]
fn server_status(shell: State<'_, Shell>) -> Value {
    shell.manager.status()
}

#[tauri::command(async)]
fn config_get(shell: State<'_, Shell>) -> Result<Value, String> {
    shell
        .manager
        .config()
        .map(|config| serde_json::json!(config))
}

#[tauri::command(async)]
fn config_save(shell: State<'_, Shell>, config: Map<String, Value>) -> Value {
    shell.manager.save_config(&config).to_json()
}

#[tauri::command(async)]
fn dialog_select_folder(window: WebviewWindow) -> Option<String> {
    let folder = rfd::FileDialog::new()
        .set_title("Select Files Sandbox Root Directory")
        .set_parent(&window)
        .pick_folder()?;
    Some(folder.to_string_lossy().into_owned())
}

#[tauri::command(async)]
fn token_generate() -> String {
    mcp_shell_manager::new_key()
}

/// The page keeps its own list; there is nothing to clear here.
#[tauri::command(async)]
fn logs_clear() {}

#[tauri::command(async)]
fn monitor_set(shell: State<'_, Shell>, enabled: bool) {
    shell.manager.set_monitoring(enabled);
}

/// SPEC-013: the owner's answer to the card with this `id`.
#[tauri::command(async)]
fn approval_answer(shell: State<'_, Shell>, id: String, allow: bool) -> bool {
    shell.manager.answer(&id, allow)
}

/// SPEC-014: a command of the history panel for the running server.
#[tauri::command(async)]
fn history_command(shell: State<'_, Shell>, frame: Value) -> bool {
    shell.manager.history(&frame)
}

/// SPEC-017: what the shell knows for the client card: the server's state and port, and its `.env`.
fn client_context(shell: &Shell) -> clients::Context {
    let status = shell.manager.status();
    let env = std::fs::read(shell.manager.env_path())
        .map(|bytes| mcp_shell_manager::dotenv::parse(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default();
    clients::Context {
        running: status["state"] == "running",
        port: status["port"]
            .as_f64()
            .filter(|port| *port >= 1.0 && *port <= 65535.0)
            .map_or(3000, |port| port as u64),
        env,
        tunnel: status["tunnelUrl"].as_str().map(str::to_owned),
    }
}

/// SPEC-017: the card before the press; nothing is written.
#[tauri::command(async)]
fn client_check(shell: State<'_, Shell>) -> Value {
    clients::check(&client_context(&shell))
}

/// SPEC-017: the press for one client. `secret` is the token the window has just created, when
/// tokens are the way in.
#[tauri::command(async)]
fn client_write(
    shell: State<'_, Shell>,
    client: String,
    secret: Option<String>,
    token_id: Option<String>,
) -> Value {
    let Some(client) = clients::Client::parse(&client) else {
        return serde_json::json!({ "ok": false, "message": "Unknown client" });
    };
    match clients::write(
        &client_context(&shell),
        client,
        secret.as_deref(),
        token_id.as_deref(),
    ) {
        Ok(done) => {
            if let Some(path) = done["path"].as_str() {
                shell.manager.note(format!(
                    "{}: the entry {} was written to {path}",
                    client.title(),
                    clients::NAME
                ));
            }
            done
        }
        Err(message) => serde_json::json!({ "ok": false, "message": message }),
    }
}

/// SPEC-017, third slice: the card of Claude Desktop through a tunnel; nothing is written.
#[tauri::command(async)]
fn client_desktop(shell: State<'_, Shell>) -> Value {
    clients::desktop(&client_context(&shell))
}

/// SPEC-017, third slice: the connector address to the clipboard, remembered for the card.
#[tauri::command(async)]
fn client_desktop_copy(shell: State<'_, Shell>) -> Value {
    let card = clients::desktop(&client_context(&shell));
    let Some(url) = card["url"].as_str().filter(|_| card["ready"] == true) else {
        return serde_json::json!({ "ok": false, "message": "Claude Desktop is not ready to connect" });
    };
    copy(url);
    match clients::desktop_seen(url) {
        Ok(()) => serde_json::json!({ "ok": true }),
        Err(message) => serde_json::json!({ "ok": false, "message": message }),
    }
}

/// SPEC-017: the undo of the last write for one client.
#[tauri::command(async)]
fn client_undo(shell: State<'_, Shell>, client: String) -> Value {
    let Some(client) = clients::Client::parse(&client) else {
        return serde_json::json!({ "ok": false, "message": "Unknown client" });
    };
    match clients::undo(client) {
        Ok(done) => {
            if let Some(path) = done["path"].as_str() {
                shell
                    .manager
                    .note(format!("{}: {path} is back as it was", client.title()));
            }
            done
        }
        Err(message) => serde_json::json!({ "ok": false, "message": message }),
    }
}

#[tauri::command]
fn window_minimize(window: WebviewWindow) {
    let _ = window.minimize();
}

#[tauri::command]
fn window_toggle_maximize(window: WebviewWindow) {
    let _ = if window.is_maximized().unwrap_or(false) {
        window.unmaximize()
    } else {
        window.maximize()
    };
}

#[tauri::command]
fn window_start_drag(window: WebviewWindow) {
    let _ = window.start_dragging();
}

#[tauri::command]
fn window_hide_to_tray(app: AppHandle) {
    tray::hide(&app);
}

#[tauri::command]
fn window_close(app: AppHandle) {
    tray::quit(&app);
}

#[tauri::command]
fn app_quit(app: AppHandle) {
    tray::quit(&app);
}

#[tauri::command]
fn open_external(url: String) {
    open(&url);
}

fn window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    WebviewWindowBuilder::new(app, tray::WINDOW, WebviewUrl::App("index.html".into()))
        .title("MCP Terminal")
        .inner_size(1040.0, 740.0)
        .min_inner_size(860.0, 600.0)
        .decorations(false)
        .transparent(true)
        .shadow(true)
        .visible(false)
        .initialization_script(include_str!("../bridge.js"))
        // The window shows only the interface it was built with: no other address.
        .on_navigation(|url| url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost"))
        .on_page_load(|window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                trace("page");
                let _ = window.show();
            }
        })
        .build()
}

/// With `MCP_SHELL_TRACE` set (the smoke run sets it), the start says how far it got, one line a
/// step, so that a start that never shows its window can be told apart from one that crashed.
fn trace(step: &str) {
    if let Some(file) = std::env::var_os("MCP_SHELL_TRACE") {
        use std::io::Write as _;
        if let Ok(mut out) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
        {
            let _ = writeln!(out, "{step}");
        }
    }
}

fn main() {
    trace("main");
    let built = tauri::Builder::default()
        // The first plugin: a second start shows the window of the first and ends.
        .plugin(tauri_plugin_single_instance::init(
            |app, _arguments, _folder| tray::show(app),
        ))
        .invoke_handler(tauri::generate_handler![
            server_start,
            server_stop,
            server_restart,
            server_status,
            config_get,
            config_save,
            dialog_select_folder,
            token_generate,
            logs_clear,
            monitor_set,
            approval_answer,
            history_command,
            client_check,
            client_write,
            client_undo,
            client_desktop,
            client_desktop_copy,
            window_minimize,
            window_toggle_maximize,
            window_start_drag,
            window_hide_to_tray,
            window_close,
            app_quit,
            open_external,
        ])
        .setup(|app| {
            use tauri::Manager as _;
            let handle = app.handle().clone();
            trace("setup");
            let (engine, engine_line) = paths::engine(&handle);
            tray::build(&handle).inspect_err(|error| trace(&format!("tray failed: {error}")))?;
            trace("tray");
            let manager = Manager::new(
                engine,
                paths::config_folder(&handle),
                Profile::PILOT,
                Box::new(ToWindow {
                    app: handle.clone(),
                }),
            );
            app.manage(Shell {
                manager,
                engine_line,
                quitting: AtomicBool::new(false),
            });
            trace("manager");
            window(&handle).inspect_err(|error| trace(&format!("window failed: {error}")))?;
            trace("window");
            Ok(())
        })
        .on_window_event(|window, event| {
            use tauri::Manager as _;
            // The cross and Alt+F4 take the same way out as the tray's exit.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                tray::quit(window.app_handle());
            }
        })
        .build(tauri::generate_context!());
    match built {
        Ok(app) => app.run(|_app, _event| {}),
        Err(error) => {
            eprintln!("MCP Terminal Shell could not start: {error}");
            std::process::exit(1);
        }
    }
}
