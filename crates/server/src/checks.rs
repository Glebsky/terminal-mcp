//! SPEC-021-rooms-4 FR-2: runs the check commands of a room after a report. The commands are the owner's, written
//! when the room was opened; they run in the folder of the member, one after another, and only the state of the
//! check is kept: the output of a command is read by nobody.

use crate::files::Files;
use crate::rooms::{CheckJob, Rooms};
use crate::terminal;
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

/// A command of a check may run ten minutes.
const TIMEOUT_MS: u64 = 600_000;
/// Output nobody reads is kept short.
const OUTPUT_BYTES: u64 = 65_536;

/// The hook for `Rooms::on_check`: every job runs on its own task and tells the rooms how it ended.
pub fn runner(
    files: Arc<Files>,
    rooms: Weak<Rooms>,
    stop: CancellationToken,
) -> impl Fn(CheckJob) + Send + Sync + 'static {
    move |job| {
        let (files, rooms, stop) = (files.clone(), rooms.clone(), stop.clone());
        tokio::spawn(async move {
            let Some(state) = run(&files, &job, &stop).await else {
                return;
            };
            if let Some(rooms) = rooms.upgrade() {
                rooms.finish_check(job.room, job.id, state);
            }
        });
    }
}

/// `passed` when every command ends with 0, `failed` when one does not (or runs out of time), `not_run` when the
/// folder cannot be used or a command cannot start; `None` when the server stops, which leaves the check running
/// on disk, and the next start calls it `not_run`.
async fn run(files: &Files, job: &CheckJob, stop: &CancellationToken) -> Option<&'static str> {
    let root = files.workspace().root().to_owned();
    let wanted = job.folder.clone().unwrap_or_else(|| root.clone());
    let Ok(cwd) = files.terminal_cwd(&wanted, &root) else {
        return Some("not_run");
    };
    let limits = terminal::Limits {
        timeout_ms: TIMEOUT_MS,
        output: OUTPUT_BYTES,
    };
    for command in &job.commands {
        match terminal::run(command, false, &cwd, TIMEOUT_MS, limits, stop).await {
            Ok(run) if run.aborted => return None,
            Ok(run) if run.failed() => return Some("failed"),
            Ok(_) => {}
            Err(_) => return Some("not_run"),
        }
    }
    Some("passed")
}
