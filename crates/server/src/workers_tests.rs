//! SPEC-022 AC5, AC13 (FR-6, FR-15, FR-19): start, status and stop of a worker through the table of
//! workers, on a local provider.
use super::*;
use crate::access::Access as Tokens;
use crate::consult::sim::{ProviderSim, Reply};
use crate::files::history::History;
use crate::room_store::{Loaded, Store};
use mcp_terminal_core::{Workspace, grant::Access, grant::Grant, paths};
use std::{fs, path::PathBuf};

struct Nowhere;

impl Store for Nowhere {
    fn load(&self) -> Loaded {
        Loaded {
            rooms: Vec::new(),
            last_room: 0,
            invites: None,
            unreadable: 0,
        }
    }
    fn save(&self, _: u64, _: &Value) -> std::io::Result<()> {
        Ok(())
    }
    fn remove(&self, _: u64) -> std::io::Result<()> {
        Ok(())
    }
    fn save_last(&self, _: u64) -> std::io::Result<()> {
        Ok(())
    }
    fn save_invites(&self, _: &Value) -> std::io::Result<()> {
        Ok(())
    }
}

struct Desk {
    workers: Workers,
    rooms: Arc<Rooms>,
    providers: Arc<Providers>,
    room: u64,
    base: String,
    folder: String,
    grant: u64,
}

impl Desk {
    fn new(name: &str, sim: &ProviderSim, access: Access) -> Self {
        let rooms = Arc::new(Rooms::open(Tokens::off(), true, Box::new(Nowhere)));
        rooms.set_subagents(true);
        let opened = rooms.command(&json!({ "type": "room:open", "goal": "g", "shared": true }));
        let room = opened["room"].as_u64().unwrap();
        let providers = Arc::new(Providers::open(
            None,
            Some(format!("workers-{name}-{}", std::process::id())),
        ));
        let given = providers.command(&json!({
            "type": "provider:set", "id": "w", "base_url": sim.url, "models": ["m"], "key": "sk-w"
        }));
        assert_eq!(given["ok"], true, "{given}");
        let base = std::env::temp_dir().join(format!("mcp-ws-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for dir in ["proj", "home", "hist"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        let base = crate::worker_files::real(base.to_str().unwrap()).unwrap();
        let history = History::open(PathBuf::from(paths::join(&base, "hist"))).unwrap();
        let files = Files::new(
            Workspace::new(&base, "", &[]),
            paths::join(&base, "home"),
            "",
            &paths::join(&base, "audit.log"),
            "",
            1 << 20,
        )
        .with_history(history);
        let folder = paths::join(&base, "proj");
        let workers = Workers::new(
            providers.clone(),
            rooms.clone(),
            Arc::new(files),
            Approvals::off(),
            terminal::Limits {
                timeout_ms: 30_000,
                output: 65_536,
            },
        );
        let mut desk = Self {
            workers,
            rooms,
            providers,
            room,
            base,
            folder,
            grant: 0,
        };
        desk.grant = desk.give(access);
        desk
    }
    fn give(&self, access: Access) -> u64 {
        let grant = Grant {
            service: "w".to_owned(),
            model: "m".to_owned(),
            folder: self.folder.clone(),
            access,
            commands: vec![],
            browser: false,
            steps: 0,
        };
        self.rooms
            .grants(self.room, |g| g.issue(grant))
            .unwrap()
            .unwrap()
    }
    fn start(&self, task: &str) -> Result<u64, String> {
        self.start_with(self.grant, task)
    }
    fn start_with(&self, grant: u64, task: &str) -> Result<u64, String> {
        let args = json!({ "grant": grant, "task": task });
        self.workers.start(self.room, &args).map(|text| {
            let told: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(told["state"], "running");
            told["worker"].as_u64().unwrap()
        })
    }
    async fn status(&self, worker: u64, wait: u64) -> Value {
        let args = json!({ "worker": worker, "wait": wait });
        let text = self.workers.status(self.room, &args).await.unwrap();
        serde_json::from_str(&text).unwrap()
    }
    async fn stop(&self, worker: u64) -> Value {
        let text = self
            .workers
            .stop(self.room, &json!({ "worker": worker }))
            .await
            .unwrap();
        serde_json::from_str(&text).unwrap()
    }
    fn text(&self, rest: &str) -> String {
        fs::read_to_string(paths::join(&self.base, &rest.replace('/', "\\"))).unwrap_or_default()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.providers
            .command(&json!({ "type": "provider:remove", "id": "w" }));
    }
}

fn varying(n: usize) -> Vec<Reply> {
    (0..n)
        .map(|n| Reply::tool("list_files", json!({ "path": format!("none{n}") }), 5))
        .collect()
}

async fn until_asked(sim: &ProviderSim, count: usize) {
    for _ in 0..200 {
        if sim.count() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the provider got {} requests, not {count}", sim.count());
}

#[tokio::test]
async fn a_worker_is_started_works_and_its_report_comes_with_the_state_done() {
    let sim = ProviderSim::start().await;
    sim.script([
        Reply::tool(
            "write_file",
            json!({ "path": "b.txt", "content": "made" }),
            20,
        ),
        Reply::text("all done", 10),
    ]);
    let desk = Desk::new("done", &sim, Access::Write);
    let worker = desk.start("make b").unwrap();
    let seen = desk.status(worker, 20).await;
    assert_eq!(seen["state"], "done", "{seen}");
    assert_eq!(seen["report"], "all done");
    assert_eq!(seen["steps"], 2);
    assert_eq!(desk.text("proj/b.txt"), "made");
}

/// AC5: a stop during a request ends it: the provider gets nothing more, the state is stopped and
/// never done, and a second stop only tells it.
#[tokio::test]
async fn a_stop_during_a_request_is_stopped_at_once_and_twice_the_same() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Slow {
        text: "late".to_owned(),
        tokens: 5,
        millis: 10_000,
    }]);
    let desk = Desk::new("stop", &sim, Access::Read);
    let worker = desk.start("wait").unwrap();
    until_asked(&sim, 1).await;
    let since = Instant::now();
    let first = desk.stop(worker).await;
    assert_eq!(first["state"], "stopped", "{first}");
    assert!(
        since.elapsed() < Duration::from_secs(5),
        "{:?}",
        since.elapsed()
    );
    assert_eq!(desk.stop(worker).await["state"], "stopped");
    let later = desk.status(worker, 0).await;
    assert_eq!(later["state"], "stopped");
    assert!(later.get("report").is_none(), "{later}");
    assert_eq!(sim.count(), 1);
}

/// FR-19 and FR-15: a call repeated without a change is `limit` with the reason loop; a worker that
/// works too long is `limit` with the reason time.
#[tokio::test]
async fn a_loop_and_a_long_work_are_limit_with_their_reasons() {
    let sim = ProviderSim::start().await;
    sim.fallback(Reply::tool("list_files", json!({}), 5));
    let desk = Desk::new("loop", &sim, Access::Read);
    let worker = desk.start("look").unwrap();
    let seen = desk.status(worker, 20).await;
    assert_eq!(
        (seen["state"].as_str(), seen["reason"].as_str()),
        (Some("limit"), Some("loop")),
        "{seen}"
    );

    let slow = ProviderSim::start().await;
    slow.script(varying(20));
    let mut desk = Desk::new("time", &slow, Access::Read);
    desk.workers = desk.workers.clone().with_time(1);
    let worker = desk.start("look").unwrap();
    let seen = desk.status(worker, 20).await;
    assert_eq!(
        (seen["state"].as_str(), seen["reason"].as_str()),
        (Some("limit"), Some("time")),
        "{seen}"
    );
}

/// AC5: a refused key is `error`, not `done` and not `limit`.
#[tokio::test]
async fn a_refused_key_is_an_error_state() {
    let sim = ProviderSim::start().await;
    sim.fallback(Reply::Status(401));
    let desk = Desk::new("error", &sim, Access::Read);
    let worker = desk.start("look").unwrap();
    let seen = desk.status(worker, 20).await;
    assert_eq!(seen["state"], "error", "{seen}");
    assert!(
        seen["reason"]
            .as_str()
            .unwrap()
            .starts_with("PROVIDER_REFUSED"),
        "{seen}"
    );
    assert!(seen.get("report").is_none());
}

#[tokio::test]
async fn what_cannot_start_is_refused_and_a_grant_has_one_worker_at_a_time() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Slow {
        text: "late".to_owned(),
        tokens: 5,
        millis: 10_000,
    }]);
    let desk = Desk::new("refuse", &sim, Access::Read);
    let no_grant = desk.start_with(99, "look").unwrap_err();
    assert!(no_grant.starts_with("NO_GRANT"), "{no_grant}");
    let empty = desk.start("   ").unwrap_err();
    assert!(empty.starts_with("INVALID"), "{empty}");
    let long = desk.start(&"x".repeat(TASK_MOST + 1)).unwrap_err();
    assert!(long.starts_with("INVALID"), "{long}");
    let worker = desk.start("look").unwrap();
    until_asked(&sim, 1).await;
    let busy = desk.start("again").unwrap_err();
    assert!(busy.starts_with("BUSY"), "{busy}");
    // The number of workers of the room is the owner's limit (FR-3).
    let set = desk
        .rooms
        .command(&json!({ "type": "room:limits", "room": desk.room, "workers": 1 }));
    assert_eq!(set["ok"], true, "{set}");
    let second = desk.give(Access::Read);
    let over = desk.start_with(second, "look").unwrap_err();
    assert!(over.starts_with("LIMIT"), "{over}");
    assert_eq!(desk.stop(worker).await["state"], "stopped");
    let missing = desk
        .workers
        .status(desk.room, &json!({ "worker": 99 }))
        .await
        .unwrap_err();
    assert!(missing.starts_with("NOT_FOUND"), "{missing}");
}

/// A worker that was stopped for the room stays stopped when its task ends late with a report.
#[tokio::test]
async fn a_stopped_worker_is_not_made_done_by_a_late_end() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Slow {
        text: "late".to_owned(),
        tokens: 5,
        millis: 10_000,
    }]);
    let desk = Desk::new("late", &sim, Access::Read);
    let worker = desk.start("wait").unwrap();
    until_asked(&sim, 1).await;
    desk.workers
        .table()
        .get_mut(&(desk.room, worker))
        .unwrap()
        .state = State::Stopped;
    desk.workers
        .finish(desk.room, worker, Outcome::Done("too late".to_owned()));
    let seen = desk.status(worker, 0).await;
    assert_eq!(seen["state"], "stopped", "{seen}");
    assert!(seen.get("report").is_none(), "{seen}");
    desk.stop(worker).await;
}

/// AC10 (FR-12): after a restart of the server a worker that was running is stopped, not run again;
/// a worker that had ended stays as it ended, with its report.
#[tokio::test]
async fn after_a_restart_a_running_worker_is_stopped_and_an_ended_one_stays() {
    let sim = ProviderSim::start().await;
    sim.script([
        Reply::text("fine", 5),
        Reply::Slow {
            text: "late".to_owned(),
            tokens: 5,
            millis: 10_000,
        },
    ]);
    let mut desk = Desk::new("restart", &sim, Access::Read);
    let file = std::env::temp_dir().join(format!("mcp-ws-{}-restart.json", std::process::id()));
    let _ = fs::remove_file(&file);
    desk.workers = desk.workers.clone().with_file(Some(file.clone()));
    let first = desk.start("one").unwrap();
    assert_eq!(desk.status(first, 20).await["state"], "done");
    let second_grant = desk.give(Access::Read);
    let second = desk.start_with(second_grant, "two").unwrap();
    until_asked(&sim, 2).await;

    let again = Workers::new(
        desk.providers.clone(),
        desk.rooms.clone(),
        desk.workers.files.clone(),
        Approvals::off(),
        desk.workers.limits,
    )
    .with_file(Some(file.clone()));
    let seen = |worker: u64| again.view(desk.room, worker).unwrap();
    let kept = seen(first);
    assert_eq!(kept["state"], "done", "{kept}");
    assert_eq!(kept["report"], "fine");
    let stopped = seen(second);
    assert_eq!(stopped["state"], "stopped", "{stopped}");
    assert_eq!(stopped["reason"], "restart");
    assert!(stopped.get("report").is_none(), "{stopped}");
    desk.stop(second).await;
    let _ = fs::remove_file(&file);
}

/// FR-11, AC10: the journal tells that a worker started, each step, each answered call (provider,
/// model, tokens) and how it ended, and holds no task, no report and no key.
#[tokio::test]
async fn the_journal_has_the_steps_and_the_end_and_no_text_and_no_key() {
    let sim = ProviderSim::start().await;
    sim.script([
        Reply::tool("list_files", json!({}), 20),
        Reply::text("REPORT-SECRET-WORDS", 10),
    ]);
    let desk = Desk::new("journal", &sim, Access::Read);
    let worker = desk.start("TASK-SECRET-WORDS").unwrap();
    assert_eq!(desk.status(worker, 20).await["state"], "done");
    let journal = desk.text("audit.log");
    for action in ["WORKER_START", "WORKER_STEP", "PROVIDER_CALL", "WORKER_END"] {
        let line = format!("\"action\":\"{action}\"");
        assert!(journal.contains(&line), "no {action} in {journal}");
    }
    assert_eq!(journal.matches("WORKER_STEP").count(), 2, "{journal}");
    assert_eq!(journal.matches("PROVIDER_CALL").count(), 2, "{journal}");
    assert!(journal.contains("\"model\":\"m\""), "{journal}");
    assert!(journal.contains("\"tokens\":20"), "{journal}");
    assert!(journal.contains("\"state\":\"done\""), "{journal}");
    for secret in ["TASK-SECRET-WORDS", "REPORT-SECRET-WORDS", "sk-w"] {
        assert!(!journal.contains(secret), "{secret} is in {journal}");
    }
}

/// The records of a room that is gone are dropped, those of a room that is there are read.
#[tokio::test]
async fn the_kept_workers_of_a_room_that_is_gone_are_dropped() {
    let sim = ProviderSim::start().await;
    let desk = Desk::new("gone", &sim, Access::Read);
    let file = std::env::temp_dir().join(format!("mcp-ws-{}-gone.json", std::process::id()));
    let record = |room: u64| json!({ "room": room, "worker": 5, "grant": 1, "state": "done", "report": "x", "steps": 1 });
    let kept = Value::Array(vec![record(desk.room), record(987_654)]);
    fs::write(&file, kept.to_string()).unwrap();
    let again = desk.workers.clone().with_file(Some(file.clone()));
    assert_eq!(again.view(desk.room, 5).unwrap()["report"], "x");
    let gone = again.view(987_654, 5).unwrap_err();
    assert!(gone.starts_with("NOT_FOUND"), "{gone}");
    let _ = fs::remove_file(&file);
}

/// Task 12: the panel sees the table of workers on the card of the room, and the owner stops a worker
/// by a frame (`room:worker_stop`); a worker that is not there is NOT_FOUND.
#[tokio::test]
async fn the_panel_sees_the_workers_and_the_owner_stops_one_by_a_frame() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Slow {
        text: "late".to_owned(),
        tokens: 5,
        millis: 10_000,
    }]);
    let desk = Desk::new("panel", &sim, Access::Read);
    desk.workers.register();
    let worker = desk.start("wait").unwrap();
    until_asked(&sim, 1).await;
    let card = || desk.rooms.command(&json!({ "type": "room:list" }))["rooms"][0].clone();
    let shown = card()["workers"][0].clone();
    assert_eq!(shown["worker"], worker, "{shown}");
    assert_eq!(shown["state"], "running", "{shown}");
    assert!(shown.get("report").is_none(), "{shown}");

    let frame = |worker: u64| json!({ "type": "room:worker_stop", "room": desk.room, "worker": worker, "request_id": "r1" });
    let stop = |worker: u64| {
        crate::grant::command(
            &desk.workers.files,
            &desk.workers.providers,
            &desk.rooms,
            &frame(worker),
        )
    };
    assert!(crate::grant::handles(&frame(worker)));
    let answer = stop(worker);
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["request_id"], "r1", "{answer}");
    assert_eq!(desk.status(worker, 5).await["state"], "stopped");
    let since = Instant::now();
    while card()["workers"][0]["state"] != "stopped" && since.elapsed().as_secs() < 3 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(card()["workers"][0]["state"], "stopped", "{}", card());
    let missing = stop(99);
    assert_eq!(missing["ok"], false, "{missing}");
    assert_eq!(missing["error"], "NOT_FOUND", "{missing}");
}

/// Task 12: the card shows how a worker ended, and not what it reported.
#[tokio::test]
async fn the_card_shows_a_worker_that_ended_and_not_its_report() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::text("SECRET-REPORT", 5)]);
    let desk = Desk::new("ended", &sim, Access::Read);
    let worker = desk.start("x").unwrap();
    assert_eq!(desk.status(worker, 20).await["state"], "done");
    let card = || desk.rooms.command(&json!({ "type": "room:list" }))["rooms"][0].clone();
    let since = Instant::now();
    while card()["workers"][0]["state"] != "done" && since.elapsed().as_secs() < 3 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let shown = card()["workers"][0].clone();
    assert_eq!(shown["worker"], worker, "{shown}");
    assert_eq!(shown["state"], "done", "{shown}");
    assert!(!card().to_string().contains("SECRET-REPORT"), "{}", card());
}

/// FR-20, AC15: the model of the grant answers 429, the next step goes to another model that may use tools.
#[tokio::test]
async fn when_the_model_of_the_grant_cannot_answer_another_one_does() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Status(429), Reply::text("from the second", 10)]);
    let desk = Desk::new("second", &sim, Access::Read);
    let given = desk.providers.command(&json!({
        "type": "provider:set", "id": "w2", "base_url": sim.url, "models": ["m2"], "key": "sk-w2"
    }));
    assert_eq!(given["ok"], true, "{given}");
    let worker = desk.start("go").unwrap();
    let seen = desk.status(worker, 20).await;
    assert_eq!(seen["state"], "done", "{seen}");
    assert_eq!(seen["report"], "from the second", "{seen}");
    assert_eq!(sim.count(), 2);
    let journal = desk.text("audit.log");
    assert!(journal.contains("\"model\":\"m2\""), "{journal}");
}

/// FR-17, AC14: the setting Off stops the workers that run, at once.
#[tokio::test]
async fn the_setting_off_stops_the_workers_that_run() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Slow {
        text: "late".to_owned(),
        tokens: 5,
        millis: 10_000,
    }]);
    let desk = Desk::new("switch", &sim, Access::Read);
    desk.workers.register();
    let worker = desk.start("wait").unwrap();
    until_asked(&sim, 1).await;
    let since = Instant::now();
    let off = desk
        .rooms
        .command(&json!({ "type": "room:advisor_mode", "mode": "off" }));
    assert_eq!(off["ok"], true, "{off}");
    let seen = desk.status(worker, 5).await;
    assert_eq!(seen["state"], "stopped", "{seen}");
    assert!(since.elapsed().as_secs() < 4, "{:?}", since.elapsed());
}

/// A worker that ends on the most steps is limit, and never done.
#[tokio::test]
async fn a_worker_that_takes_the_most_steps_ends_as_limit_and_not_as_done() {
    let sim = ProviderSim::start().await;
    sim.script(varying(60));
    let desk = Desk::new("steps", &sim, Access::Read);
    let worker = desk.start("never ends").unwrap();
    let seen = desk.status(worker, 40).await;
    assert_eq!(seen["state"], "limit", "{seen}");
    assert_eq!(sim.count() as u64, crate::worker::STEPS_MOST);
    assert!(seen.get("report").is_none(), "{seen}");
}

/// A worker whose task does not hear the stop is stopped for the room when the time of the stop is over.
#[tokio::test]
async fn a_worker_that_does_not_hear_the_stop_is_stopped_for_the_room_all_the_same() {
    let sim = ProviderSim::start().await;
    let mut desk = Desk::new("forced", &sim, Access::Read);
    desk.workers = desk
        .workers
        .clone()
        .with_stop_within(std::time::Duration::from_millis(150));
    desk.rooms
        .ledger(desk.room, |l| l.start(9))
        .unwrap()
        .unwrap();
    desk.workers.table().insert(
        (desk.room, 9),
        Slot {
            grant: desk.grant,
            state: State::Running,
            reason: None,
            report: None,
            steps: 0,
            waiting: None,
            cancel: CancellationToken::new(),
        },
    );
    let seen = desk.stop(9).await;
    assert_eq!(seen["state"], "stopped", "{seen}");
    assert!(seen.get("report").is_none(), "{seen}");
}

/// A worker whose task does not hear any stop: the table holds it as running.
fn deaf(desk: &Desk, worker: u64) {
    desk.rooms
        .ledger(desk.room, |l| l.start(worker))
        .unwrap()
        .unwrap();
    desk.workers.table().insert(
        (desk.room, worker),
        Slot {
            grant: desk.grant,
            state: State::Running,
            reason: None,
            report: None,
            steps: 0,
            waiting: None,
            cancel: CancellationToken::new(),
        },
    );
}

/// The button of the owner has the same time of a stop as the tool: a worker that does not hear it is stopped for the room.
#[tokio::test]
async fn the_button_of_the_owner_stops_a_worker_that_does_not_hear_it_when_the_time_is_over() {
    let sim = ProviderSim::start().await;
    let mut desk = Desk::new("button", &sim, Access::Read);
    desk.workers = desk
        .workers
        .clone()
        .with_stop_within(std::time::Duration::from_millis(150));
    desk.workers.register();
    deaf(&desk, 9);
    assert!(desk.rooms.stop_worker(desk.room, 9));
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    let seen = desk.status(9, 0).await;
    assert_eq!(seen["state"], "stopped", "{seen}");
}

/// The setting Off has it too.
#[tokio::test]
async fn the_setting_off_stops_a_worker_that_does_not_hear_it_when_the_time_is_over() {
    let sim = ProviderSim::start().await;
    let mut desk = Desk::new("offdeaf", &sim, Access::Read);
    desk.workers = desk
        .workers
        .clone()
        .with_stop_within(std::time::Duration::from_millis(150));
    desk.workers.register();
    deaf(&desk, 9);
    let answer = desk
        .rooms
        .command(&json!({ "type": "room:advisor_mode", "mode": "off" }));
    assert_eq!(answer["ok"], true, "{answer}");
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    let seen = desk.status(9, 0).await;
    assert_eq!(seen["state"], "stopped", "{seen}");
}

/// AC6 through the table: a path another holder has booked is refused to a worker, another is written.
#[tokio::test]
async fn a_worker_cannot_write_where_another_holds_a_booking_and_can_write_elsewhere() {
    let sim = ProviderSim::start().await;
    sim.script([
        Reply::tool(
            "write_file",
            json!({ "path": "held.txt", "content": "no" }),
            10,
        ),
        Reply::tool(
            "write_file",
            json!({ "path": "free.txt", "content": "yes" }),
            10,
        ),
        Reply::text("finished", 5),
    ]);
    let desk = Desk::new("booked", &sim, Access::Write);
    let held = paths::join(&desk.folder, "held.txt");
    desk.rooms.book_for_test(desk.room, &held, "agent-7");
    let worker = desk.start("write two files").unwrap();
    let seen = desk.status(worker, 20).await;
    assert_eq!(seen["state"], "done", "{seen}");
    assert_eq!(
        desk.text("proj/held.txt"),
        "",
        "the booked file was written"
    );
    assert_eq!(desk.text("proj/free.txt"), "yes");
}
