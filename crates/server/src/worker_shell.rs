//! SPEC-022 FR-8, FR-18 (task 8): the terminal of a worker. Its folder is the folder of the grant. A
//! command on the list of the owner runs at once; one with a chain, a redirection or a substitution
//! is refused; any other waits for the owner on a card of SPEC-013 with its own risk, and nobody to
//! answer (no shell, approvals off) is a refusal, never a yes. Only the level full has a shell.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "agent_work, task 10 of SPEC-022, calls it")
)]

use crate::approval::{Approvals, Risk};
use crate::command_risk;
use crate::files::{Files, history};
use crate::terminal;
use mcp_terminal_core::TERMINAL_EXECUTE;
use mcp_terminal_core::command::{Verdict, judge};
use mcp_terminal_core::grant::Access;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const RUN: &str = "run_command";
const COMMAND_LONGEST: usize = 2000;
/// What the card shows of the command.
const SHOWN: usize = 300;

pub struct WorkerShell {
    files: Arc<Files>,
    approvals: Approvals,
    folder: String,
    label: String,
    commands: Vec<String>,
    limits: terminal::Limits,
}

impl WorkerShell {
    /// `None` unless the level is full: without it commands are not available (FR-18).
    pub fn new(
        files: Arc<Files>,
        approvals: Approvals,
        folder: &str,
        access: Access,
        commands: Vec<String>,
        label: &str,
        limits: terminal::Limits,
    ) -> Option<Self> {
        access.runs().then(|| Self {
            files,
            approvals,
            folder: folder.to_owned(),
            label: label.to_owned(),
            commands,
            limits,
        })
    }

    /// The definition the model gets.
    pub fn tool(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": RUN,
                "description": "Run one PowerShell command in your folder. Commands of the list run at once, no chains, redirections or substitutions; any other command waits for the owner and may be refused.",
                "parameters": {
                    "type": "object",
                    "properties": { "command": { "type": "string" } },
                    "required": ["command"]
                }
            }
        })
    }

    pub async fn run(&self, args: &Value, cancel: &CancellationToken) -> Result<String, String> {
        let command = args["command"].as_str().unwrap_or_default().trim();
        if command.is_empty() || command.chars().count() > COMMAND_LONGEST {
            return Err("INVALID: command is a text of up to 2000 characters".to_owned());
        }
        match judge(command, &self.commands) {
            Verdict::Chain => {
                return Err(
                    "CHAIN: a command with a chain, a redirection, a substitution or brackets is not run; send one plain command"
                        .to_owned(),
                );
            }
            Verdict::Listed => {}
            Verdict::Other => self.card(command, cancel).await?,
        }
        let mask = |text: &str| self.files.workspace().mask(text);
        let (files, root, label) = (self.files.clone(), self.folder.clone(), self.label.clone());
        let checkpoint = tokio::task::spawn_blocking(move || {
            history::in_session(&label, || files.checkpoint(TERMINAL_EXECUTE, &root))
        })
        .await
        .ok()
        .flatten();
        let run = terminal::run(
            command,
            false,
            &self.folder,
            self.limits.timeout_ms,
            self.limits,
            cancel,
        )
        .await
        .map_err(|_| "ERROR: the shell did not start".to_owned())?;
        if let Some(checkpoint) = checkpoint {
            let (files, ok) = (self.files.clone(), !run.timed_out && !run.aborted);
            let _ = tokio::task::spawn_blocking(move || checkpoint.finish(&files, ok)).await;
        }
        self.files
            .audit_terminal(command, "powershell", &self.folder, &run);
        let text = run.json().pretty(&mask);
        if run.failed() { Err(text) } else { Ok(text) }
    }

    /// A command that is not on the list: a card, and the worker waits for the answer.
    async fn card(&self, command: &str, cancel: &CancellationToken) -> Result<(), String> {
        if !self.approvals.enabled() {
            return Err(
                "NEEDS_APPROVAL: this command is not on the list and approvals are off, so nobody can allow it"
                    .to_owned(),
            );
        }
        let mask = |text: &str| self.files.workspace().mask(text);
        let verdict = command_risk::classify(command, false).await;
        // A command outside the list always has a card: at least a low risk.
        let risk = if verdict.risk == Risk::None {
            Risk::Low
        } else {
            verdict.risk
        };
        let mut extra =
            json!({ "commands": verdict.commands.iter().map(|c| mask(c)).collect::<Vec<_>>() });
        if let Some(reason) = verdict.reason {
            extra["reason"] = json!(reason);
        }
        let summary: String = mask(command).chars().take(SHOWN).collect();
        self.approvals
            .ask_with(
                &self.files,
                TERMINAL_EXECUTE,
                risk,
                summary,
                extra,
                &self.folder,
                cancel,
            )
            .await
            .map_err(|text| format!("DENIED: {text}"))
    }
}

#[cfg(test)]
#[path = "worker_shell_tests.rs"]
mod tests;
