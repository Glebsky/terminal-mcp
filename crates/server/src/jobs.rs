//! SPEC-016, second slice: background jobs (`TOOLS_V2=on`). A long command runs in its own Windows job
//! object; its output goes into a ring of 2 MiB that is read by position. A job belongs to the token
//! it was started with, or without tokens to the session; anyone else is told it does not exist.
use crate::terminal;
use mcp_terminal_handles::job::Job;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub const JOB_START: &str = "job_start";
pub const JOB_STATUS: &str = "job_status";
pub const JOB_OUTPUT: &str = "job_output";
pub const JOB_STOP: &str = "job_stop";
pub const TOOLS: [&str; 4] = [JOB_START, JOB_STATUS, JOB_OUTPUT, JOB_STOP];

/// Owner's decision 14.12: 4 running per owner, 8 in all, 2 MiB of output each, kept an hour.
const PER_OWNER: usize = 4;
const RUNNING: usize = 8;
const RING: usize = 2 * 1024 * 1024;
const KEEP_MS: u64 = 3_600_000;
/// Finished jobs kept at most, so that memory stays bounded.
const KEPT: usize = 32;
const READ_DEFAULT: u64 = 64 * 1024;
const READ_MOST: u64 = 1024 * 1024;
const ENDED: u32 = 1;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Exited,
    TimedOut,
    Stopped,
    /// The server stopped and took the job with it: never reported as a success.
    ServerStopped,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
            Self::TimedOut => "timed_out",
            Self::Stopped => "stopped",
            Self::ServerStopped => "server_stopped",
        }
    }
}

struct Status {
    state: State,
    exit_code: Option<i32>,
    ended: Option<u64>,
}

/// The last `RING` bytes of output; `start` is the position of the first one kept.
#[derive(Default)]
struct Ring {
    bytes: VecDeque<u8>,
    start: u64,
}

impl Ring {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend(chunk);
        let over = self.bytes.len().saturating_sub(RING);
        if over > 0 {
            self.bytes.drain(..over);
            self.start += over as u64;
        }
    }
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}

struct Entry {
    owner: String,
    started: u64,
    status: Mutex<Status>,
    ring: Mutex<Ring>,
    stop: Notify,
}

/// What is told when a job ends (SPEC-014, second slice: its checkpoint).
pub type Ended = Box<dyn FnOnce(bool) + Send>;

pub struct Jobs {
    all: Mutex<BTreeMap<String, Arc<Entry>>>,
    server: CancellationToken,
    count: Mutex<u64>,
}

fn missing() -> String {
    "NOT_FOUND: no such job".to_owned()
}

fn feed<R: AsyncRead + Unpin + Send + 'static>(mut from: R, entry: Arc<Entry>) {
    tokio::spawn(async move {
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match from.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(read) => lock(&entry.ring).push(&chunk[..read]),
            }
        }
    });
}

/// The text of `bytes`, without a character cut at either edge; how many bytes were skipped at the
/// start and dropped at the end.
fn whole_chars(bytes: &[u8], cut_start: bool) -> (String, usize, usize) {
    let mut from = 0;
    if cut_start {
        while from < bytes.len() && from < 3 && bytes[from] & 0xc0 == 0x80 {
            from += 1;
        }
    }
    let rest = &bytes[from..];
    let end = match std::str::from_utf8(rest) {
        Ok(_) => rest.len(),
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        Err(_) => rest.len(),
    };
    (
        String::from_utf8_lossy(&rest[..end]).into_owned(),
        from,
        rest.len() - end,
    )
}

impl Jobs {
    /// `server` is cancelled when the server stops: every running job ends with it.
    pub fn new(server: CancellationToken) -> Self {
        Self {
            all: Mutex::new(BTreeMap::new()),
            server,
            count: Mutex::new(0),
        }
    }

    fn prune(all: &mut BTreeMap<String, Arc<Entry>>) {
        let now = now_ms();
        all.retain(|_, e| {
            lock(&e.status)
                .ended
                .is_none_or(|ended| now.saturating_sub(ended) < KEEP_MS)
        });
        let mut ended: Vec<(u64, String)> = all
            .iter()
            .filter_map(|(id, e)| lock(&e.status).ended.map(|t| (t, id.clone())))
            .collect();
        if ended.len() > KEPT {
            ended.sort();
            for (_, id) in ended.iter().take(ended.len() - KEPT) {
                all.remove(id);
            }
        }
    }

    fn find(&self, owner: &str, id: &str) -> Result<Arc<Entry>, String> {
        lock(&self.all)
            .get(id)
            .filter(|e| e.owner == owner)
            .cloned()
            .ok_or_else(missing)
    }

    /// `job_start`: runs `command` in `cwd` in the background. `ended` is told when it ends,
    /// `true` when it ended by itself or by `job_stop` (SPEC-014, second slice).
    pub fn start(
        &self,
        owner: &str,
        command: &str,
        cmd: bool,
        cwd: &str,
        timeout_ms: u64,
        ended: Option<Ended>,
    ) -> Result<Value, String> {
        let id = {
            let mut all = lock(&self.all);
            Self::prune(&mut all);
            let running = |e: &&Arc<Entry>| lock(&e.status).state == State::Running;
            if all.values().filter(running).count() >= RUNNING {
                return Err(format!("LIMIT: {RUNNING} jobs are running already"));
            }
            if all
                .values()
                .filter(running)
                .filter(|e| e.owner == owner)
                .count()
                >= PER_OWNER
            {
                return Err(format!("LIMIT: you have {PER_OWNER} jobs running already"));
            }
            let mut count = lock(&self.count);
            *count += 1;
            let mut random = [0u8; 4];
            let _ = getrandom::fill(&mut random);
            format!(
                "job-{}-{}",
                *count,
                random
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            )
        };
        let tree = Job::ending_with_owner().map_err(|e| format!("FAILED: no job object: {e}"))?;
        let mut child = terminal::start(command, cmd, cwd, &tree).map_err(|error| {
            format!(
                "FAILED: spawn {} {error}",
                if cmd { "cmd.exe" } else { "powershell.exe" }
            )
        })?;
        let entry = Arc::new(Entry {
            owner: owner.to_owned(),
            started: now_ms(),
            status: Mutex::new(Status {
                state: State::Running,
                exit_code: None,
                ended: None,
            }),
            ring: Mutex::new(Ring::default()),
            stop: Notify::new(),
        });
        if let Some(out) = child.stdout.take() {
            feed(out, entry.clone());
        }
        if let Some(err) = child.stderr.take() {
            feed(err, entry.clone());
        }
        lock(&self.all).insert(id.clone(), entry.clone());
        let server = self.server.clone();
        let limit = Duration::from_millis(timeout_ms.min(terminal::MOST_TIMEOUT_MS));
        let started = entry.started;
        tokio::spawn(async move {
            let (state, exit_code) = tokio::select! {
                status = child.wait() => (State::Exited, status.ok().and_then(|s| s.code())),
                () = tokio::time::sleep(limit) => (State::TimedOut, None),
                () = entry.stop.notified() => (State::Stopped, None),
                () = server.cancelled() => (State::ServerStopped, None),
            };
            let finished = matches!(state, State::Exited | State::Stopped);
            // Whatever the shell left behind ends with the job (the job object kills on close too).
            let _ = tree.terminate(ENDED);
            if state != State::Exited {
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            }
            {
                let mut status = lock(&entry.status);
                status.state = state;
                status.exit_code = exit_code;
                status.ended = Some(now_ms());
            }
            drop(tree);
            if let Some(ended) = ended {
                let _ = tokio::task::spawn_blocking(move || ended(finished)).await;
            }
        });
        Ok(json!({ "job_id": id, "state": "running", "started_at": started }))
    }

    fn view(id: &str, e: &Entry) -> Value {
        let status = lock(&e.status);
        let end = status.ended.unwrap_or_else(now_ms);
        json!({
            "job_id": id,
            "state": status.state.word(),
            "exit_code": status.exit_code,
            "started_at": e.started,
            "ended_at": status.ended,
            "duration_ms": end.saturating_sub(e.started),
            "output_end": lock(&e.ring).end(),
        })
    }

    /// `job_status`.
    pub fn status(&self, owner: &str, id: &str) -> Result<Value, String> {
        let entry = self.find(owner, id)?;
        Ok(Self::view(id, &entry))
    }

    /// `job_output`: output from position `cursor`, at most `max_bytes`. When the ring has moved past
    /// `cursor`, `lost` says so and the answer starts where the kept output starts.
    pub fn output(
        &self,
        owner: &str,
        id: &str,
        cursor: u64,
        max_bytes: Option<u64>,
    ) -> Result<Value, String> {
        let entry = self.find(owner, id)?;
        let most = max_bytes.unwrap_or(READ_DEFAULT).clamp(1, READ_MOST) as usize;
        let ring = lock(&entry.ring);
        let lost = cursor < ring.start;
        let from = cursor.max(ring.start).min(ring.end());
        let skip = (from - ring.start) as usize;
        let bytes: Vec<u8> = ring.bytes.iter().skip(skip).take(most).copied().collect();
        drop(ring);
        let (data, skipped, dropped) = whole_chars(&bytes, lost);
        let first = from + skipped as u64;
        let next = from + (bytes.len() - dropped) as u64;
        let mut answer = Self::view(id, &entry);
        answer["from"] = json!(first);
        answer["next_cursor"] = json!(next);
        answer["lost"] = json!(lost);
        answer["data"] = json!(data);
        Ok(answer)
    }

    /// SPEC-021-rooms-2 FR-17: ends every running job `owner` started, and everything they started.
    pub fn stop_owner(&self, owner: &str) {
        for entry in lock(&self.all).values().filter(|e| e.owner == owner) {
            if lock(&entry.status).state == State::Running {
                entry.stop.notify_one();
            }
        }
    }

    /// `job_stop`: ends the job and everything it started. Repeating it changes nothing.
    pub fn stop(&self, owner: &str, id: &str) -> Result<Value, String> {
        let entry = self.find(owner, id)?;
        if lock(&entry.status).state == State::Running {
            entry.stop.notify_one();
        }
        Ok(Self::view(id, &entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_keeps_the_last_bytes_and_their_positions() {
        let mut ring = Ring::default();
        ring.push(&vec![b'a'; RING]);
        ring.push(b"bc");
        assert_eq!(ring.start, 2);
        assert_eq!(ring.end(), RING as u64 + 2);
        assert_eq!(ring.bytes.back(), Some(&b'c'));
    }

    #[test]
    fn a_cut_character_waits_for_the_next_read() {
        let text = "я".as_bytes();
        let (data, skipped, dropped) = whole_chars(&[b'x', text[0]], false);
        assert_eq!((data.as_str(), skipped, dropped), ("x", 0, 1));
        let (data, skipped, _) = whole_chars(&[text[1], b'y'], true);
        assert_eq!((data.as_str(), skipped), ("y", 1));
    }
}
