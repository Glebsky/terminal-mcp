//! The tray icon, its menu and what the window does when it is shown, hidden or closed. The menu
//! repeats `updateTrayMenu` of desktop/src/main/index.ts and adds the start-with-Windows mark
//! (SPEC-012 FR-7).

use crate::{Shell, autostart};
use mcp_shell_manager::rooms::RoomLine;
use serde_json::Value;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};

const TRAY: &str = "main";
pub const WINDOW: &str = "main";

/// The last status and the lines of the block of rooms: the menu is rebuilt when either changes.
static LAST_STATUS: Mutex<Value> = Mutex::new(Value::Null);
static ROOM_LINES: Mutex<Vec<RoomLine>> = Mutex::new(Vec::new());

fn visible(app: &AppHandle) -> bool {
    app.get_webview_window(WINDOW)
        .is_some_and(|window| window.is_visible().unwrap_or(false))
}

pub fn show(app: &AppHandle) {
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    // Shutting down: the window is not brought back.
    if shell.quitting.load(Ordering::SeqCst) {
        return;
    }
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    refresh(app, &shell.manager.status());
}

/// SPEC-013: a call waits for the owner. The window comes up with the card and asks for attention;
/// the hint of the tray says why.
pub fn attention(app: &AppHandle) {
    show(app);
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Critical));
    }
    if let Some(tray) = app.tray_by_id(TRAY) {
        let _ = tray.set_tooltip(Some("MCP Terminal — ждёт одобрения"));
    }
}
pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.hide();
    }
    if let Some(shell) = app.try_state::<Shell>() {
        refresh(app, &shell.manager.status());
    }
}

fn toggle(app: &AppHandle) {
    let focused = app
        .get_webview_window(WINDOW)
        .is_some_and(|window| window.is_focused().unwrap_or(false));
    match (visible(app), focused) {
        (true, true) => hide(app),
        _ => show(app),
    }
}

/// The one way out for the title bar's cross, Alt+F4 and the tray: the window disappears at once,
/// the server is stopped, and the program ends when the server has released its port (SPEC-004).
pub fn quit(app: &AppHandle) {
    let Some(shell) = app.try_state::<Shell>() else {
        return app.exit(0);
    };
    if shell.quitting.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.hide();
    }
    let manager = shell.manager.clone();
    let app = app.clone();
    std::thread::spawn(move || {
        manager.stop();
        app.exit(0);
    });
}

fn provider_label(provider: &str) -> &str {
    match provider {
        "ngrok" => "ngrok",
        "tuna" => "Tuna",
        "cloudflare" => "Cloudflare",
        "localtunnel" => "LocalTunnel",
        _ => "Local only",
    }
}

/// The address an MCP client connects to, as the tray copies it.
pub fn mcp_url(status: &Value) -> String {
    let text = |key: &str| status[key].as_str().unwrap_or_default();
    if !text("tunnelUrl").is_empty() {
        return format!("{}/mcp", text("tunnelUrl"));
    }
    let host = if ["0.0.0.0", "::", "[::]"].contains(&text("host")) {
        "127.0.0.1"
    } else {
        text("host")
    };
    let authority = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    format!("http://{authority}:{}/mcp", status["port"])
}

fn menu(app: &AppHandle, status: &Value) -> tauri::Result<Menu<Wry>> {
    let text = |key: &str| status[key].as_str().unwrap_or_default();
    let state = text("state");
    let (running, starting) = (state == "running", state == "starting");
    let item = |id: &str, label: &str, enabled: bool| {
        MenuItem::with_id(app, id, label, enabled, None::<&str>)
    };
    let separator = || PredefinedMenuItem::separator(app);
    let status_label = match state {
        "running" => format!("Статус: Работает (порт {})", status["port"]),
        "starting" => "Статус: Запуск сервера...".to_owned(),
        "error" => "Статус: Ошибка".to_owned(),
        _ => "Статус: Остановлен".to_owned(),
    };
    let tunnel_state = if text("tunnelState").is_empty() {
        "disabled"
    } else {
        text("tunnelState")
    };
    let mut items: Vec<Box<dyn IsMenuItem<Wry>>> = vec![
        Box::new(item(
            "window",
            if visible(app) {
                "Скрыть окно в трей"
            } else {
                "Открыть MCP Terminal"
            },
            true,
        )?),
        Box::new(separator()?),
        Box::new(item("status", &status_label, false)?),
        Box::new(item(
            "tunnel",
            &format!(
                "Tunnel: {} · {tunnel_state}",
                provider_label(text("tunnelProvider"))
            ),
            false,
        )?),
    ];
    if running {
        items.push(Box::new(item(
            "copy",
            if tunnel_state == "unverified" {
                "Copy MCP URL (unverified)"
            } else {
                "Copy MCP URL"
            },
            true,
        )?));
    }
    if !text("tunnelUrl").is_empty() {
        items.push(Box::new(item(
            "public",
            "🌐 Открыть публичный адрес",
            true,
        )?));
    }
    items.push(Box::new(separator()?));
    items.push(if running {
        Box::new(item("stop", "Остановить сервер", true)?)
    } else {
        Box::new(item("start", "Запустить сервер", !starting)?)
    });
    // SPEC-014: the history panel over the window.
    items.push(Box::new(item("history", "История…", running)?));
    // SPEC-015: the tokens panel over the window.
    // SPEC-015, third slice: the owner's explicit step to seal the secrets of .env.
    items.push(Box::new(item("seal", "Зашифровать секреты .env", true)?));
    items.push(Box::new(item("tokens", "Токены…", running)?));
    // SPEC-017: the card that connects a client; it says itself what is missing.
    // SPEC-021: the rooms of agents.
    items.push(Box::new(item("rooms", "Комнаты…", running)?));
    // SPEC-021-rooms-2 FR-10: the open rooms with who is in and the free seats; a click shows the panel.
    if running {
        let lines = ROOM_LINES.lock().map(|l| l.clone()).unwrap_or_default();
        for line in &lines {
            let id = line
                .room
                .map_or_else(|| "rooms-more".to_owned(), |n| format!("room-{n}"));
            items.push(Box::new(item(
                &id,
                &format!("   {}", line.label),
                line.room.is_some(),
            )?));
        }
    }
    items.push(Box::new(item("clients", "Подключить клиент…", true)?));
    items.push(Box::new(item("restart", "Перезапустить сервер", running)?));
    items.push(Box::new(separator()?));
    items.push(Box::new(CheckMenuItem::with_id(
        app,
        "autostart",
        "Запускать вместе с Windows",
        true,
        autostart::enabled(),
        None::<&str>,
    )?));
    items.push(Box::new(separator()?));
    items.push(Box::new(item("quit", "Выход из приложения", true)?));
    let items: Vec<&dyn IsMenuItem<Wry>> = items.iter().map(AsRef::as_ref).collect();
    Menu::with_items(app, &items)
}

/// Rebuilds the menu and the hint for a status. Called on the main thread.
pub fn refresh(app: &AppHandle, status: &Value) {
    if let Ok(mut last) = LAST_STATUS.lock() {
        *last = status.clone();
    }
    let Some(tray) = app.tray_by_id(TRAY) else {
        return;
    };
    if let Ok(menu) = menu(app, status) {
        let _ = tray.set_menu(Some(menu));
    }
    let hint = if status["state"] == "running" {
        format!("MCP Terminal — Работает (порт {})", status["port"])
    } else {
        "MCP Terminal — Остановлен".to_owned()
    };
    let _ = tray.set_tooltip(Some(hint));
}

/// The answer to `room:list` for the tray (SPEC-021-rooms-2 FR-10): the block is rebuilt only when its
/// lines changed. Called on the main thread.
pub fn rooms_changed(app: &AppHandle, answer: &Value) {
    let lines = mcp_shell_manager::rooms::tray_lines(answer);
    let changed = ROOM_LINES
        .lock()
        .map(|mut old| {
            let same = *old == lines;
            if !same {
                *old = lines;
            }
            !same
        })
        .unwrap_or(false);
    if changed {
        let status = LAST_STATUS.lock().map(|s| s.clone()).unwrap_or(Value::Null);
        if !status.is_null() {
            refresh(app, &status);
        }
    }
}

fn chosen(app: &AppHandle, id: &str) {
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    let manager = shell.manager.clone();
    let status = manager.status();
    match id {
        "window" if visible(app) => hide(app),
        "window" => show(app),
        "copy" => crate::copy(&mcp_url(&status)),
        "public" => crate::open(status["tunnelUrl"].as_str().unwrap_or_default()),
        "start" => {
            let line = shell.engine_line.clone();
            std::thread::spawn(move || {
                manager.note(line);
                manager.start();
            });
        }
        "stop" => {
            std::thread::spawn(move || manager.stop());
        }
        "restart" => {
            std::thread::spawn(move || manager.restart());
        }
        "autostart" => {
            if let Err(error) = autostart::set(!autostart::enabled()) {
                manager.note(format!("Start with Windows was not changed: {error}"));
            }
            refresh(app, &status);
        }
        "seal" => {
            std::thread::spawn(move || {
                let text = manager.seal_secrets();
                manager.note(text);
            });
        }
        "history" => {
            show(app);
            let _ = app.emit("history:open", ());
        }
        "tokens" => {
            show(app);
            let _ = app.emit("tokens:open", ());
        }
        id if id == "rooms" || id.starts_with("room-") => {
            show(app);
            let _ = app.emit("rooms:open", ());
        }
        "clients" => {
            show(app);
            let _ = app.emit("clients:open", ());
        }
        "quit" => quit(app),
        _ => {}
    }
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip("MCP Terminal — Остановлен")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| chosen(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| match event {
            // One click switches the window, a double click always shows it.
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => toggle(tray.app_handle()),
            TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => show(tray.app_handle()),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_copied_address_is_one_a_client_can_reach() {
        assert_eq!(
            mcp_url(&json!({ "host": "0.0.0.0", "port": 31100 })),
            "http://127.0.0.1:31100/mcp"
        );
        assert_eq!(
            mcp_url(&json!({ "host": "::1", "port": 31100 })),
            "http://[::1]:31100/mcp"
        );
        assert_eq!(
            mcp_url(&json!({ "host": "127.0.0.1", "port": 1, "tunnelUrl": "https://a.invalid" })),
            "https://a.invalid/mcp"
        );
    }
}
