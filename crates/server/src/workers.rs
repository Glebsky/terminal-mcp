//! SPEC-022 FR-6 (task 10): `agent_work`, the table of the workers of the rooms. A coordinator starts
//! a worker with a task and the number of a grant of the owner, asks how it is (and waits up to 45 s
//! for a change) and stops it. A worker is running, done, stopped, limit (with the reason limit, loop
//! or time) or error: a stopped, a limited and a failed worker is never shown as done. Stopping is
//! idempotent and takes at most 5 s.

use crate::access::Principal;
use crate::approval::Approvals;
use crate::files::{Files, audit::Noted};
use crate::providers::Providers;
use crate::rooms::Rooms;
use crate::terminal;
use crate::worker::{self, Event, Job, Outcome, TIME_MOST_MS};
use crate::worker_browser::WorkerBrowser;
use crate::worker_files::WorkerFiles;
use crate::worker_shell::WorkerShell;
use mcp_terminal_core::route::Want;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

pub const TOOL: &str = "agent_work";
/// The longest task and the longest report, in characters.
pub const TASK_MOST: usize = 4000;
const REPORT_MOST: usize = 4000;
/// `status` waits for a change this long at most, in seconds.
const WAIT_MOST: u64 = 45;
/// A stop is told to the worker and waited for this long.
const STOP_WITHIN: Duration = Duration::from_secs(5);
/// One request of a worker to a model ends after this long.
const REQUEST_MOST: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Done,
    Stopped,
    Limit,
    Error,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Done => "done",
            State::Stopped => "stopped",
            State::Limit => "limit",
            State::Error => "error",
        }
    }
}

struct Slot {
    grant: u64,
    state: State,
    reason: Option<String>,
    report: Option<String>,
    steps: u64,
    waiting: Option<u64>,
    cancel: CancellationToken,
}

impl Slot {
    fn view(&self, worker: u64) -> Value {
        let mut view = json!({ "worker": worker, "state": self.state.name(), "steps": self.steps });
        if let Some(reason) = &self.reason {
            view["reason"] = json!(reason);
        }
        if let Some(report) = &self.report {
            view["report"] = json!(report);
        }
        if let (State::Running, Some(until)) = (self.state, self.waiting) {
            view["waiting_until"] = json!(until);
        }
        view
    }
}

type Table = Arc<Mutex<BTreeMap<(u64, u64), Slot>>>;

#[derive(Clone)]
pub struct Workers {
    providers: Arc<Providers>,
    rooms: Arc<Rooms>,
    files: Arc<Files>,
    approvals: Approvals,
    limits: terminal::Limits,
    table: Table,
    time_ms: u64,
    stop_within: Duration,
    /// FR-12: where the workers are kept, and a lock so that two writes do not mix.
    file: Option<PathBuf>,
    saving: Arc<Mutex<()>>,
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn cut(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

impl Workers {
    pub fn new(
        providers: Arc<Providers>,
        rooms: Arc<Rooms>,
        files: Arc<Files>,
        approvals: Approvals,
        limits: terminal::Limits,
    ) -> Self {
        Self {
            providers,
            rooms,
            files,
            approvals,
            limits,
            table: Arc::new(Mutex::new(BTreeMap::new())),
            time_ms: TIME_MOST_MS,
            stop_within: STOP_WITHIN,
            file: None,
            saving: Arc::new(Mutex::new(())),
        }
    }

    /// FR-12: the workers are kept in this file, apart from the report of nothing else. A worker that was
    /// running when the server stopped is `stopped` now (reason restart), and the records of rooms
    /// that are gone are dropped.
    pub fn with_file(mut self, file: Option<PathBuf>) -> Self {
        if let Some(path) = &file {
            let loaded = load(path, &self.rooms);
            *self.table() = loaded;
        }
        self.file = file;
        self.register();
        self
    }

    /// Task 12: the owner can stop a worker of the table from the panel; this tells the rooms how.
    pub fn register(&self) {
        let me = self.clone();
        self.rooms.on_worker_stop(Box::new(move |room, worker| {
            let cancel = match me.table().get(&(room, worker)) {
                Some(slot) => slot.cancel.clone(),
                None => return false,
            };
            cancel.cancel();
            me.force_later(vec![(room, worker)]);
            true
        }));
        let me = self.clone();
        self.rooms.on_workers_off(Box::new(move || {
            let running: Vec<(u64, u64)> = me
                .table()
                .iter()
                .filter(|(_, slot)| slot.state == State::Running)
                .map(|(key, slot)| {
                    slot.cancel.cancel();
                    *key
                })
                .collect();
            me.force_later(running);
        }));
    }

    /// A worker that does not end when it was told to is stopped for the room when the time of a
    /// stop is over, as the tool agent_work does; this is the same for the button and the setting Off.
    fn force_later(&self, workers: Vec<(u64, u64)>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let me = self.clone();
        runtime.spawn(async move {
            tokio::time::sleep(me.stop_within).await;
            for (room, worker) in workers {
                me.force_stop(room, worker);
            }
        });
    }

    /// A worker that is still running is stopped for the room all the same.
    fn force_stop(&self, room: u64, worker: u64) {
        let forced = match self.table().get_mut(&(room, worker)) {
            Some(slot) if slot.state == State::Running => {
                slot.state = State::Stopped;
                slot.waiting = None;
                true
            }
            _ => false,
        };
        if forced {
            self.rooms.ledger(room, |l| l.stop(worker));
            self.ended(room, worker);
        }
    }
    /// Task 12: what the panel shows of the workers of a room; no report.
    fn publish(&self, room: u64) {
        let views: Vec<Value> = self
            .table()
            .iter()
            .filter(|((r, _), _)| *r == room)
            .map(|((_, worker), slot)| {
                let mut view = slot.view(*worker);
                if let Some(map) = view.as_object_mut() {
                    map.remove("report");
                }
                view
            })
            .collect();
        self.rooms.show_workers(room, Value::Array(views));
    }

    /// FR-11: a line of the journal, with no text of a request or of an answer, no key and no file.
    fn note(&self, action: &str, details: &[(&str, Noted<'_>)]) {
        self.files.audit(action, details);
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let _one = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let records: Vec<Value> = self
            .table()
            .iter()
            .map(|((room, worker), slot)| {
                let mut record = slot.view(*worker);
                record["room"] = json!(room);
                record["grant"] = json!(slot.grant);
                record
            })
            .collect();
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let temp = file.with_extension("tmp");
        if std::fs::write(&temp, Value::Array(records).to_string()).is_ok() {
            let _ = std::fs::rename(&temp, file);
        }
    }
    /// A shorter time of work, for the tests.
    #[cfg(test)]
    pub fn with_time(mut self, time_ms: u64) -> Self {
        self.time_ms = time_ms;
        self
    }

    /// How long a stop waits for the worker before it stops it for the room all the same.
    #[cfg(test)]
    pub fn with_stop_within(mut self, within: Duration) -> Self {
        self.stop_within = within;
        self
    }

    fn table(&self) -> MutexGuard<'_, BTreeMap<(u64, u64), Slot>> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a worker of `room` with the grant the coordinator names.
    pub fn start(&self, room: u64, args: &Value) -> Result<String, String> {
        let task = args["task"].as_str().unwrap_or_default().trim().to_owned();
        if task.is_empty() || task.chars().count() > TASK_MOST {
            return Err("INVALID: the task is 1 to 4000 characters".to_owned());
        }
        let Some(id) = args["grant"].as_u64() else {
            return Err("INVALID: grant is the number of a grant the owner gave".to_owned());
        };
        let Some(found) = self.rooms.grants(room, |g| g.live.get(&id).cloned()) else {
            return Err("NOT_FOUND: No such room".to_owned());
        };
        let Some(grant) = found else {
            return Err("NO_GRANT: the owner gave no grant with this number".to_owned());
        };
        let cancel = CancellationToken::new();
        let worker = {
            let mut table = self.table();
            let running = table
                .iter()
                .any(|((r, _), s)| *r == room && s.grant == id && s.state == State::Running);
            if running {
                return Err("BUSY: a worker of this grant works already".to_owned());
            }
            let worker = table
                .keys()
                .filter(|(r, _)| *r == room)
                .map(|(_, w)| *w)
                .max()
                .unwrap_or(0)
                + 1;
            match self.rooms.ledger(room, |l| l.start(worker)) {
                Some(Ok(())) => {}
                Some(Err(_)) => {
                    return Err("LIMIT: enough workers run already".to_owned());
                }
                None => return Err("NOT_FOUND: No such room".to_owned()),
            }
            table.insert(
                (room, worker),
                Slot {
                    grant: id,
                    state: State::Running,
                    reason: None,
                    report: None,
                    steps: 0,
                    waiting: None,
                    cancel: cancel.clone(),
                },
            );
            worker
        };
        self.note(
            "WORKER_START",
            &[
                ("room", Noted::Count(room)),
                ("worker", Noted::Count(worker)),
                ("grant", Noted::Count(id)),
                ("service", Noted::Text(&grant.service)),
                ("model", Noted::Text(&grant.model)),
            ],
        );
        self.save();
        self.publish(room);
        let this = self.clone();
        tokio::spawn(async move {
            let label = format!("worker:{room}:{worker}");
            let files = WorkerFiles::new(
                this.files.clone(),
                &grant.folder,
                grant.access,
                room,
                worker,
                Box::new({
                    // FR-8: a path that another token has booked is not written by a worker.
                    let rooms = this.rooms.clone();
                    let holder = label.clone();
                    move |paths: &[String]| rooms.write_blocked(Some(&holder), paths)
                }),
            );
            let shell = WorkerShell::new(
                this.files.clone(),
                this.approvals.clone(),
                &grant.folder,
                grant.access,
                grant.commands.clone(),
                &label,
                this.limits,
            );
            let browser =
                WorkerBrowser::new(this.files.clone(), &grant.folder, &label, grant.browser);
            let want = Want {
                kind: None,
                service: Some(grant.service.clone()),
                model: Some(grant.model.clone()),
                tools: true,
            };
            let watcher = this.clone();
            let observe = move |event: Event| {
                {
                    let mut table = watcher.table();
                    if let Some(slot) = table.get_mut(&(room, worker)) {
                        match &event {
                            Event::Step(n) => slot.steps = *n,
                            Event::Waiting(until) => slot.waiting = *until,
                            Event::Call { .. } => {}
                        }
                    }
                }
                watcher.publish(room);
                let (room_n, worker_n) = (Noted::Count(room), Noted::Count(worker));
                match &event {
                    Event::Step(n) => watcher.note(
                        "WORKER_STEP",
                        &[
                            ("room", room_n),
                            ("worker", worker_n),
                            ("step", Noted::Count(*n)),
                        ],
                    ),
                    Event::Call {
                        service,
                        model,
                        tokens,
                    } => watcher.note(
                        "PROVIDER_CALL",
                        &[
                            ("room", room_n),
                            ("worker", worker_n),
                            ("provider", Noted::Text(service)),
                            ("model", Noted::Text(model)),
                            ("tokens", Noted::Count(*tokens)),
                            ("result", Noted::Text("ok")),
                        ],
                    ),
                    Event::Waiting(_) => {}
                }
            };
            let job = Job {
                providers: &this.providers,
                rooms: &this.rooms,
                room,
                worker,
                files: &files,
                shell: shell.as_ref(),
                browser: browser.as_ref(),
                want: &want,
                observe: Some(&observe),
                max_ms: this.time_ms,
                tick: Duration::from_secs(1),
            };
            let outcome = worker::run(&job, &task, &cancel, &unix_ms, REQUEST_MOST).await;
            this.finish(room, worker, outcome);
        });
        Ok(json!({ "ok": true, "worker": worker, "state": "running" }).to_string())
    }

    /// A worker ends: what it ended as is told once, and a worker that was stopped stays stopped.
    fn finish(&self, room: u64, worker: u64, outcome: Outcome) {
        let (state, reason, report) = match outcome {
            Outcome::Done(report) => (State::Done, None, Some(cut(&report, REPORT_MOST))),
            Outcome::Stopped => (State::Stopped, None, None),
            Outcome::Limit => (State::Limit, Some("limit".to_owned()), None),
            Outcome::Looped => (State::Limit, Some("loop".to_owned()), None),
            Outcome::TimedOut => (State::Limit, Some("time".to_owned()), None),
            Outcome::Error(text) => (State::Error, Some(cut(&text, 300)), None),
        };
        if let Some(slot) = self.table().get_mut(&(room, worker))
            && slot.state == State::Running
        {
            slot.state = state;
            slot.reason = reason;
            slot.report = report;
            slot.waiting = None;
        }
        self.rooms.ledger(room, |l| l.stop(worker));
        self.ended(room, worker);
    }

    /// FR-11: the end of a worker is journaled (what it ended as, no report) and kept.
    fn ended(&self, room: u64, worker: u64) {
        if let Ok(view) = self.view(room, worker) {
            let state = view["state"].as_str().unwrap_or_default();
            let reason = view["reason"].as_str().unwrap_or_default();
            self.note(
                "WORKER_END",
                &[
                    ("room", Noted::Count(room)),
                    ("worker", Noted::Count(worker)),
                    ("state", Noted::Text(state)),
                    ("reason", Noted::Text(reason)),
                ],
            );
        }
        self.save();
        self.publish(room);
    }

    fn view(&self, room: u64, worker: u64) -> Result<Value, String> {
        self.table()
            .get(&(room, worker))
            .map(|slot| slot.view(worker))
            .ok_or_else(|| "NOT_FOUND: no such worker in this room".to_owned())
    }

    fn worker_of(args: &Value) -> Result<u64, String> {
        args["worker"]
            .as_u64()
            .ok_or_else(|| "INVALID: worker is the number start answered".to_owned())
    }

    /// How a worker is; with `wait` seconds (at most 45) it waits for it to end.
    pub async fn status(&self, room: u64, args: &Value) -> Result<String, String> {
        let worker = Self::worker_of(args)?;
        let wait = args["wait"].as_u64().unwrap_or(0).min(WAIT_MOST);
        let end = Instant::now() + Duration::from_secs(wait);
        loop {
            let view = self.view(room, worker)?;
            let left = end.saturating_duration_since(Instant::now());
            if view["state"] != "running" || left.is_zero() {
                return Ok(view.to_string());
            }
            tokio::time::sleep(left.min(Duration::from_millis(50))).await;
        }
    }

    /// Stops a worker, and tells how it is. Again, or after the end, it only tells.
    pub async fn stop(&self, room: u64, args: &Value) -> Result<String, String> {
        let worker = Self::worker_of(args)?;
        let cancel = self
            .table()
            .get(&(room, worker))
            .map(|slot| slot.cancel.clone())
            .ok_or_else(|| "NOT_FOUND: no such worker in this room".to_owned())?;
        cancel.cancel();
        let end = Instant::now() + self.stop_within;
        while Instant::now() < end && self.view(room, worker)?["state"] == "running" {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        self.force_stop(room, worker);
        Ok(self.view(room, worker)?.to_string())
    }
}

/// The tool: the coordinator of a room starts, asks after and stops the workers of its room.
pub async fn tool(
    workers: &Workers,
    rooms: &Rooms,
    who: &Principal,
    args: Option<&Map<String, Value>>,
) -> Result<String, String> {
    let room = rooms.coordinator_room(who).map_err(|code| {
        let line = match code {
            "OFF" => "Subagents are off",
            _ => "Only the coordinator of a room runs workers",
        };
        format!("{code}: {line}")
    })?;
    let asked = Value::Object(args.cloned().unwrap_or_default());
    match asked["action"].as_str().unwrap_or_default() {
        "start" => workers.start(room, &asked),
        "status" => workers.status(room, &asked).await,
        "stop" => workers.stop(room, &asked).await,
        _ => Err("INVALID: action is start, status or stop".to_owned()),
    }
}

/// The workers kept in a file; one that was running is stopped, as the server does not run it any more.
fn load(file: &Path, rooms: &Rooms) -> BTreeMap<(u64, u64), Slot> {
    let mut table = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(file) else {
        return table;
    };
    let Ok(Value::Array(records)) = serde_json::from_str::<Value>(&text) else {
        return table;
    };
    for record in records {
        let (Some(room), Some(worker), Some(grant)) = (
            record["room"].as_u64(),
            record["worker"].as_u64(),
            record["grant"].as_u64(),
        ) else {
            continue;
        };
        if rooms.ledger(room, |_| ()).is_none() {
            continue;
        }
        let word = record["state"].as_str().unwrap_or_default();
        let state = match word {
            "done" => State::Done,
            "limit" => State::Limit,
            "error" => State::Error,
            _ => State::Stopped,
        };
        let reason = match word {
            "running" => Some("restart".to_owned()),
            _ => record["reason"].as_str().map(str::to_owned),
        };
        table.insert(
            (room, worker),
            Slot {
                grant,
                state,
                reason,
                report: record["report"].as_str().map(str::to_owned),
                steps: record["steps"].as_u64().unwrap_or(0),
                waiting: None,
                cancel: CancellationToken::new(),
            },
        );
    }
    table
}

#[cfg(test)]
#[path = "workers_tests.rs"]
mod tests;
