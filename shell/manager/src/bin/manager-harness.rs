//! Lets tests/shell drive the manager without a window: commands come as JSON lines on stdin,
//! answers and events leave as JSON lines on stdout, in the order they happened. When stdin closes
//! the server is stopped and the harness exits.
//!
//! `manager-harness --project <folder with dist\index.js> --config <folder with .env> --node <node.exe>`
//! or `--program <server.exe>` in place of `--project` and `--node`; `--port <default port>`.

use mcp_shell_manager::{Engine, LogEntry, Manager, Profile, Sink};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::thread;

/// One writer for every thread, so that lines never mix.
static OUT: Mutex<()> = Mutex::new(());

fn say(message: &Value) {
    let _one_at_a_time = OUT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut out = std::io::stdout().lock();
    // A closed stdout means the test is gone; the read of stdin ends the harness.
    let _ = writeln!(out, "{message}").and_then(|()| out.flush());
}

struct Lines;

impl Sink for Lines {
    fn status(&self, status: &Value) {
        say(&json!({ "event": "status", "status": status }));
    }

    fn log(&self, entry: &LogEntry) {
        say(&json!({ "event": "log", "entry": entry.to_json() }));
    }

    fn snapshot(&self, snapshot: &Value) {
        say(&json!({ "event": "snapshot", "snapshot": snapshot }));
    }

    fn history(&self, frame: &Value) {
        say(&json!({ "event": "history", "frame": frame }));
    }
}

fn option(name: &str) -> Option<String> {
    let mut arguments = std::env::args().skip(1);
    arguments
        .find(|argument| argument == name)
        .and_then(|_| arguments.next())
}

fn answer(manager: &Manager, command: &str, message: &Value) -> Result<Value, String> {
    match command {
        "status" => Ok(manager.status()),
        "envPath" => Ok(json!(manager.env_path())),
        "setMonitoring" => {
            manager.set_monitoring(
                message["enabled"]
                    .as_bool()
                    .ok_or("setMonitoring needs enabled")?,
            );
            Ok(Value::Null)
        }
        "start" => Ok(manager.start().to_json()),
        "stop" => Ok(manager.stop().to_json()),
        "restart" => Ok(manager.restart().to_json()),
        "getConfig" => manager.config().map(|config| json!(config)),
        "history" => Ok(json!(manager.history(&message["frame"]))),
        "saveConfig" => Ok(manager
            .save_config(
                message["config"]
                    .as_object()
                    .ok_or("saveConfig needs config")?,
            )
            .to_json()),
        other => Err(format!("unknown command {other}")),
    }
}

fn reply(manager: &Manager, message: &Value) {
    let id = &message["id"];
    say(
        &match answer(manager, message["cmd"].as_str().unwrap_or(""), message) {
            Ok(value) => json!({ "id": id, "ok": true, "value": value }),
            Err(error) => json!({ "id": id, "ok": false, "error": error }),
        },
    );
}

fn main() -> ExitCode {
    let Some(folder) = option("--config") else {
        eprintln!("manager-harness: --config <folder> is required");
        return ExitCode::from(2);
    };
    let engine = match (option("--program"), option("--project"), option("--node")) {
        (Some(program), _, _) => Engine::Native {
            program: PathBuf::from(program),
        },
        (None, Some(project), Some(node)) => Engine::Node {
            node: PathBuf::from(node),
            project,
        },
        _ => {
            eprintln!("manager-harness: give --program, or --project with --node");
            return ExitCode::from(2);
        }
    };
    let profile = match option("--port").map(|port| port.parse()) {
        None => Profile::ELECTRON,
        Some(Ok(port)) => Profile { port },
        Some(Err(_)) => {
            eprintln!("manager-harness: --port is a number from 1 to 65535");
            return ExitCode::from(2);
        }
    };
    let manager = Manager::new(engine, folder, profile, Box::new(Lines));
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // What takes time runs beside the reading, as a window's commands do; the rest answers in order.
        if matches!(
            message["cmd"].as_str(),
            Some("start" | "stop" | "restart" | "saveConfig" | "getConfig")
        ) {
            let manager = manager.clone();
            thread::spawn(move || reply(&manager, &message));
        } else {
            reply(&manager, &message);
        }
    }
    manager.stop();
    ExitCode::SUCCESS
}
