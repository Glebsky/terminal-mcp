//! Private desktop control pipe, not the MCP transport. No request data is written to it.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    mem,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;

pub fn emit(value: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "[CTL] {value}")?;
    out.flush()
}

// The parent sees bounded counts and fixed operation labels only, never request bodies, headers, or paths.
#[derive(Default)]
struct Window {
    enabled: bool,
    generation: u64,
    received: u64,
    sent: u64,
    total_received: u64,
    total_sent: u64,
    requests: u64,
    active: u64,
    // Event streams open right now: a gauge, not a counter of the window, so `set` carries it over.
    streams: u64,
    unmeasured_responses: u64,
    operations: BTreeMap<&'static str, (u64, u64)>,
    last: Option<(&'static str, Option<&'static str>, u64, &'static str)>,
    presence: Presence,
}

/// Closed streams kept as history; older ones are forgotten, so a snapshot stays bounded.
const KEPT_CLOSED: usize = 16;
/// The longest line of the shell; a longer one is dropped. The largest provider (32 marked models
/// and a key of 2560 bytes, SPEC-022) takes about 8 KiB.
const LINE_MOST: usize = 16 * 1024;

/// R2c: what the server itself observed about who is connected. A row is one legacy event stream, or
/// the stateless requests under one self-declared name. Rows are never merged by name: a name is a
/// caption, not an identity. No key, session identifier, address or request content is kept here.
#[derive(Default)]
struct Presence {
    streams: Vec<Stream>,
    callers: Vec<Caller>,
}
struct Stream {
    /// Tells the streams apart inside the server; never leaves it.
    id: Arc<str>,
    name: Option<&'static str>,
    open: bool,
    requests: u64,
    last_seen: u64,
}
struct Caller {
    name: Option<&'static str>,
    active: u64,
    requests: u64,
    last_seen: Option<u64>,
}
impl Presence {
    fn rows(&self) -> Vec<Value> {
        let streams = self.streams.iter().map(|s| {
            json!({
                "name": s.name, "transport": "legacy-sse",
                "state": if s.open { "connected" } else { "disconnected" },
                "sessions": u64::from(s.open), "requests": s.requests, "lastSeen": s.last_seen
            })
        });
        // A caller whose only request was refused or is not answered yet has shown nothing to report.
        let callers = self
            .callers
            .iter()
            .filter(|c| c.active > 0 || c.last_seen.is_some())
            .map(|c| {
                json!({
                    "name": c.name, "transport": "stateless-http",
                    "state": if c.active > 0 { "requesting" } else { "seen" },
                    "sessions": 0, "requests": c.requests, "lastSeen": c.last_seen
                })
            });
        streams.chain(callers).collect()
    }
}
#[derive(Clone)]
pub struct Monitor(Arc<Mutex<Window>>);
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
impl Monitor {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Window {
            enabled: true,
            ..Window::default()
        })))
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Window> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn set(&self, enabled: bool) {
        let mut w = self.lock();
        if w.enabled != enabled {
            // A stream that is open stays an observation; what was only history is not carried over.
            let mut open = mem::take(&mut w.presence.streams);
            open.retain(|stream| stream.open);
            *w = Window {
                enabled,
                generation: w.generation.wrapping_add(1),
                streams: w.streams,
                presence: Presence {
                    streams: open,
                    callers: Vec::new(),
                },
                ..Window::default()
            };
        }
    }
    pub fn generation(&self) -> Option<u64> {
        let w = self.lock();
        w.enabled.then_some(w.generation)
    }
    pub fn begin(
        &self,
        gen_id: u64,
        operation: &'static str,
        received: u64,
        transport: &'static str,
    ) -> Option<Observation> {
        let mut w = self.lock();
        if !w.enabled || w.generation != gen_id {
            return None;
        }
        w.requests += 1;
        w.active += 1;
        w.received += received;
        w.total_received += received;
        w.operations.entry(operation).or_default().0 += received;
        Some(Observation {
            monitor: Some(self.clone()),
            generation: gen_id,
            operation,
            transport,
        })
    }
    /// How many legacy event streams are open right now.
    pub fn streams(&self, open: usize) {
        self.lock().streams = open as u64;
    }
    /// An authorized legacy event stream was opened: one row, connected.
    pub fn stream_opened(&self, id: &Arc<str>) {
        self.lock().presence.streams.push(Stream {
            id: id.clone(),
            name: None,
            open: true,
            requests: 0,
            last_seen: now_ms(),
        });
    }
    /// The server saw that stream end. Its row stays as history, the oldest history goes.
    pub fn stream_closed(&self, id: &str) {
        let mut w = self.lock();
        let streams = &mut w.presence.streams;
        if let Some(stream) = streams.iter_mut().find(|s| s.open && &*s.id == id) {
            stream.open = false;
        }
        while streams.iter().filter(|s| !s.open).count() > KEPT_CLOSED {
            let Some(oldest) = streams.iter().position(|s| !s.open) else {
                break;
            };
            streams.remove(oldest);
        }
    }
    /// An authorized MCP message arrived: on a stream it belongs to that stream's row, on `/mcp` to
    /// the row of the name it declared. Nothing is noted while monitoring is off.
    pub fn arrive(
        &self,
        transport: &'static str,
        session: Option<&str>,
        declared: Option<&'static str>,
    ) -> Visit {
        let mut w = self.lock();
        let mut who = Who::Nobody;
        if w.enabled {
            if transport == "legacy-sse" {
                let found = session.and_then(|id| {
                    w.presence
                        .streams
                        .iter_mut()
                        .find(|s| s.open && &*s.id == id)
                });
                if let Some(stream) = found {
                    stream.name = stream.name.or(declared);
                    who = Who::Stream(stream.id.clone());
                }
            } else {
                let callers = &mut w.presence.callers;
                let at = callers
                    .iter()
                    .position(|c| c.name == declared)
                    .unwrap_or_else(|| {
                        callers.push(Caller {
                            name: declared,
                            active: 0,
                            requests: 0,
                            last_seen: None,
                        });
                        callers.len() - 1
                    });
                callers[at].active += 1;
                who = Who::Caller(declared);
            }
        }
        Visit {
            monitor: self.clone(),
            generation: w.generation,
            who,
        }
    }
    /// A stream request has no body to measure; what is written to the stream comes through `stream_sent`.
    pub fn stream_request(&self) {
        let mut w = self.lock();
        if w.enabled {
            w.requests += 1;
        }
    }
    /// Bytes written to a stream count in the window that is current when they are written.
    pub fn stream_sent(&self, operation: &'static str, sent: u64) {
        let mut w = self.lock();
        if w.enabled {
            w.sent += sent;
            w.total_sent += sent;
            w.operations.entry(operation).or_default().1 += sent;
        }
    }
    fn snapshot(&self) -> Option<Value> {
        let mut w = self.lock();
        if !w.enabled {
            return None;
        }
        let ops: Vec<_> = mem::take(&mut w.operations)
            .into_iter()
            .map(|(op, (received, sent))| json!({"operation":op,"received":received,"sent":sent}))
            .collect();
        let received = mem::take(&mut w.received);
        let sent = mem::take(&mut w.sent);
        let last = w.last.map(|(op, declared, ts, transport)| {
            json!({
                "operation": op, "declaredClient": declared, "sampledAt": ts,
                "transport": transport, "state": "seen"
            })
        });
        Some(json!({"type": "monitor:snapshot", "snapshot": {
            "received": received, "sent": sent, "totalReceived": w.total_received,
            "totalSent": w.total_sent, "totalRequests": w.requests, "activeRequests": w.active + w.streams,
            "activeHttp": w.active, "activeSse": w.streams, "operations": ops, "recentClients": [],
            "presence": w.presence.rows(),
            "lastActivity": last, "unmeasuredResponses": w.unmeasured_responses, "sampledAt": now_ms()
        }}))
    }
    pub fn start_reporter(&self, stop: CancellationToken) -> io::Result<()> {
        // A parent that is slow to read its pipe must not block the single-threaded HTTP runtime.
        let m = self.clone();
        std::thread::Builder::new()
            .name("desktop-monitor".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    if stop.is_cancelled() {
                        break;
                    }
                    if let Some(frame) = m.snapshot()
                        && emit(frame).is_err()
                    {
                        stop.cancel();
                        break;
                    }
                }
            })?;
        Ok(())
    }
}
pub struct Observation {
    monitor: Option<Monitor>,
    generation: u64,
    operation: &'static str,
    transport: &'static str,
}
impl Observation {
    pub fn finish(mut self, sent: Option<u64>, success: bool, declared: Option<&'static str>) {
        let Some(m) = self.monitor.take() else {
            return;
        };
        let mut w = m.lock();
        if w.generation != self.generation {
            return;
        }
        w.active = w.active.saturating_sub(1);
        if let Some(n) = sent {
            w.sent += n;
            w.total_sent += n;
            w.operations.entry(self.operation).or_default().1 += n;
        } else {
            w.unmeasured_responses += 1;
        } // An unfamiliar streaming body is not a zero-byte response.
        if success {
            w.last = Some((self.operation, declared, now_ms(), self.transport));
        }
    }
}
enum Who {
    Nobody,
    Stream(Arc<str>),
    Caller(Option<&'static str>),
}
/// One message between its arrival and its answer, for the row it belongs to.
pub struct Visit {
    monitor: Monitor,
    generation: u64,
    who: Who,
}
impl Visit {
    /// The answer is known. Only an accepted message confirms contact.
    pub fn finish(mut self, success: bool) {
        self.leave(success);
    }
    fn leave(&mut self, success: bool) {
        let who = mem::replace(&mut self.who, Who::Nobody);
        let mut w = self.monitor.lock();
        // Rows of an earlier window are gone or were counted anew; an old answer must not touch them.
        if w.generation != self.generation {
            return;
        }
        match who {
            Who::Nobody => {}
            Who::Stream(id) => {
                let found = w
                    .presence
                    .streams
                    .iter_mut()
                    .find(|s| Arc::ptr_eq(&s.id, &id));
                if let Some(stream) = found.filter(|_| success) {
                    stream.requests += 1;
                    stream.last_seen = now_ms();
                }
            }
            Who::Caller(name) => {
                if let Some(caller) = w.presence.callers.iter_mut().find(|c| c.name == name) {
                    caller.active = caller.active.saturating_sub(1);
                    if success {
                        caller.requests += 1;
                        caller.last_seen = Some(now_ms());
                    }
                }
            }
        }
    }
}
impl Drop for Visit {
    fn drop(&mut self) {
        // A request that was abandoned before its answer is no longer under way and confirms nothing.
        self.leave(false);
    }
}
impl Drop for Observation {
    fn drop(&mut self) {
        let Some(m) = self.monitor.as_ref() else {
            return;
        };
        let mut w = m.lock();
        if w.generation == self.generation {
            w.active = w.active.saturating_sub(1);
        }
    }
}

fn read_until_stop(
    mut input: impl Read,
    mut set_monitor: impl FnMut(bool),
    mut approve: impl FnMut(&str, bool),
    mut history: impl FnMut(Value),
) {
    let mut buf = [0u8; 1024];
    let mut line = Vec::new();
    let mut discard = false;
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        for &byte in &buf[..n] {
            if byte == b'\n' {
                if !discard && let Ok(v) = serde_json::from_slice::<Value>(&line) {
                    match v.get("type").and_then(Value::as_str) {
                        Some("shutdown") => return,
                        Some("monitor:set") => {
                            if let Some(enabled) = v.get("enabled").and_then(Value::as_bool) {
                                set_monitor(enabled);
                            }
                        }
                        // SPEC-013: the owner's answer to one waiting call.
                        Some("approval:response") => {
                            let id = v.get("id").and_then(Value::as_str);
                            let allow = match v.get("decision").and_then(Value::as_str) {
                                Some("allow") => Some(true),
                                Some("deny") => Some(false),
                                _ => None,
                            };
                            if let (Some(id), Some(allow)) = (id, allow) {
                                approve(id, allow);
                            }
                        }
                        // SPEC-014: a command of the history, answered on its own thread.
                        Some(kind)
                            if kind.starts_with("history:")
                                || kind.starts_with("token:")
                                || kind.starts_with("room:")
                                || kind.starts_with("provider:") =>
                        {
                            history(v)
                        }
                        _ => {}
                    }
                }
                line.clear();
                discard = false;
            } else if !discard {
                if line.len() < LINE_MOST {
                    line.push(byte)
                } else {
                    discard = true;
                    line.clear();
                }
            }
        }
    }
}

pub fn watch_parent(
    stop: CancellationToken,
    monitor: Monitor,
    approvals: crate::approval::Approvals,
    files: std::sync::Arc<crate::files::Files>,
    access: std::sync::Arc<crate::access::Access>,
    rooms: std::sync::Arc<crate::rooms::Rooms>,
    providers: std::sync::Arc<crate::providers::Providers>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("desktop-control".into())
        .spawn(move || {
            read_until_stop(
                io::stdin().lock(),
                |on| monitor.set(on),
                |id, allow| approvals.respond(id, allow),
                |frame| {
                    let (files, access, rooms, providers) = (
                        files.clone(),
                        access.clone(),
                        rooms.clone(),
                        providers.clone(),
                    );
                    std::thread::spawn(move || {
                        let token = frame["type"]
                            .as_str()
                            .is_some_and(|k| k.starts_with("token:"));
                        let room = frame["type"]
                            .as_str()
                            .is_some_and(|k| k.starts_with("room:"));
                        let provider = frame["type"]
                            .as_str()
                            .is_some_and(|k| k.starts_with("provider:"));
                        let answer = if provider {
                            providers.command(&frame)
                        } else if token {
                            let out = access.command(&frame);
                            if frame["type"] == "token:revoke"
                                && out["ok"] == true
                                && let Some(id) = frame["id"].as_str()
                            {
                                rooms.on_token_revoked(id);
                            }
                            out
                        } else if room && crate::grant::handles(&frame) {
                            crate::grant::command(&files, &providers, &rooms, &frame)
                        } else if room {
                            rooms.command(&frame)
                        } else {
                            files.history_command(&frame)
                        };
                        let _ = emit(answer);
                    });
                },
            );
            // Nobody is left to answer: every waiting call is refused before the server stops.
            approvals.shell_gone();
            stop.cancel();
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_in_flight_response_does_not_pollute_a_new_observation_window() {
        let m = Monitor::new();
        let gen_id = m.generation().unwrap();
        let late = m.begin(gen_id, "tools/list", 11, "stateless-http").unwrap();
        assert_eq!(m.snapshot().unwrap()["snapshot"]["activeHttp"], 1);
        m.set(false);
        assert!(m.snapshot().is_none());
        m.set(true);
        let active = m
            .begin(m.generation().unwrap(), "initialize", 5, "stateless-http")
            .unwrap();
        late.finish(Some(99), true, None);
        let f = m.snapshot().unwrap();
        assert_eq!(f["snapshot"]["totalSent"], 0);
        assert_eq!(f["snapshot"]["activeHttp"], 1);
        assert!(f["snapshot"]["lastActivity"].is_null());
        drop(active);
        assert_eq!(m.snapshot().unwrap()["snapshot"]["activeHttp"], 0);
    }
    fn presence(m: &Monitor) -> Vec<Value> {
        m.snapshot().unwrap()["snapshot"]["presence"]
            .as_array()
            .unwrap()
            .clone()
    }
    #[test]
    fn streams_are_rows_of_their_own_and_a_closed_one_is_disconnected() {
        let m = Monitor::new();
        let (a, b): (Arc<str>, Arc<str>) = ("a".into(), "b".into());
        m.stream_opened(&a);
        m.stream_opened(&b);
        // The same declared name on both: still two rows.
        m.arrive("legacy-sse", Some("a"), Some("Cursor"))
            .finish(true);
        m.arrive("legacy-sse", Some("b"), Some("Cursor"))
            .finish(true);
        let rows = presence(&m);
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row["name"], "Cursor");
            assert_eq!(row["state"], "connected");
            assert_eq!(row["sessions"], 1);
            assert_eq!(row["requests"], 1);
        }
        m.stream_closed("a");
        let rows = presence(&m);
        assert_eq!(rows[0]["state"], "disconnected");
        assert_eq!(rows[0]["sessions"], 0);
        assert_eq!(rows[1]["state"], "connected");
        m.stream_closed("b");
        assert!(
            presence(&m)
                .iter()
                .all(|row| row["state"] == "disconnected")
        );
        // No identifier of a session leaves the server.
        let text = m.snapshot().unwrap().to_string();
        assert!(!text.contains("\"id\""));
    }
    #[test]
    fn a_stateless_caller_is_requesting_and_then_only_seen() {
        let m = Monitor::new();
        let visit = m.arrive("stateless-http", None, None);
        let rows = presence(&m);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["state"], "requesting");
        assert!(rows[0]["name"].is_null());
        assert!(rows[0]["lastSeen"].is_null());
        visit.finish(true);
        let rows = presence(&m);
        assert_eq!(rows[0]["state"], "seen");
        assert_eq!(rows[0]["sessions"], 0);
        assert_eq!(rows[0]["requests"], 1);
        assert!(rows[0]["lastSeen"].is_number());
        // Another name is another row; a refused or abandoned request shows nothing.
        m.arrive("stateless-http", None, Some("Codex"))
            .finish(false);
        drop(m.arrive("stateless-http", None, Some("Notion")));
        assert_eq!(presence(&m).len(), 1);
        m.arrive("stateless-http", None, Some("Codex")).finish(true);
        assert_eq!(presence(&m).len(), 2);
    }
    #[test]
    fn a_message_for_a_stream_that_is_not_open_makes_no_row() {
        let m = Monitor::new();
        m.arrive("legacy-sse", Some("nobody"), Some("Cursor"))
            .finish(true);
        m.arrive("legacy-sse", None, None).finish(true);
        assert!(presence(&m).is_empty());
    }
    #[test]
    fn switching_the_monitor_keeps_open_streams_and_drops_history() {
        let m = Monitor::new();
        let (a, b): (Arc<str>, Arc<str>) = ("a".into(), "b".into());
        m.stream_opened(&a);
        m.stream_opened(&b);
        m.stream_closed("b");
        m.arrive("stateless-http", None, None).finish(true);
        let late = m.arrive("stateless-http", None, Some("Codex"));
        assert_eq!(presence(&m).len(), 4);
        m.set(false);
        // Nothing is noted while monitoring is off, but a stream that opens then is still open later.
        m.arrive("stateless-http", None, None).finish(true);
        let c: Arc<str> = "c".into();
        m.stream_opened(&c);
        m.set(true);
        late.finish(true);
        let rows = presence(&m);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row["state"] == "connected"));
    }
    #[test]
    fn closed_streams_are_kept_only_up_to_a_bound() {
        let m = Monitor::new();
        for n in 0..(KEPT_CLOSED + 5) {
            let id: Arc<str> = n.to_string().into();
            m.stream_opened(&id);
            m.stream_closed(&id);
        }
        assert_eq!(presence(&m).len(), KEPT_CLOSED);
    }
    #[test]
    fn malformed_and_oversized_lines_do_not_become_commands() {
        let mut bytes = vec![b' '; LINE_MOST + 200];
        bytes.extend_from_slice(
            b"{\"type\":\"shutdown\"}\nnot-json\n{\"type\":\"other\"}\n{\"type\":\"shutdown\"}\r\n",
        );
        // Restrict read size to prove that the actual shutdown, not EOF or the discarded tail, ended the loop.
        struct ByteReader<'a>(&'a [u8]);
        impl Read for ByteReader<'_> {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                self.0.read(&mut out[..1])
            }
        }
        bytes.extend_from_slice(b"after");
        let mut input = ByteReader(bytes.as_slice());
        read_until_stop(
            &mut input,
            |_| panic!("unexpected monitor command"),
            |_, _| panic!("unexpected approval"),
            |_| {},
        );
        assert_eq!(input.0, b"after");
    }
    #[test]
    fn open_streams_add_to_active_requests_and_survive_a_monitoring_toggle() {
        let m = Monitor::new();
        m.streams(2);
        m.stream_request();
        m.stream_sent("GET /sse", 40);
        let busy = m
            .begin(m.generation().unwrap(), "ping", 7, "legacy-sse")
            .unwrap();
        let f = m.snapshot().unwrap();
        assert_eq!(f["snapshot"]["activeSse"], 2);
        assert_eq!(f["snapshot"]["activeHttp"], 1);
        assert_eq!(f["snapshot"]["activeRequests"], 3);
        assert_eq!(f["snapshot"]["totalRequests"], 2);
        assert_eq!(f["snapshot"]["totalSent"], 40);
        busy.finish(Some(8), true, None);
        let f = m.snapshot().unwrap();
        assert_eq!(f["snapshot"]["activeRequests"], 2);
        assert_eq!(f["snapshot"]["lastActivity"]["transport"], "legacy-sse");
        m.set(false);
        m.stream_request();
        m.stream_sent("GET /sse", 5);
        m.set(true);
        let f = m.snapshot().unwrap();
        assert_eq!(
            f["snapshot"]["activeSse"], 2,
            "a toggle must not forget an open stream"
        );
        assert_eq!(f["snapshot"]["totalRequests"], 0);
        assert_eq!(f["snapshot"]["totalSent"], 0);
        m.streams(0);
        assert_eq!(m.snapshot().unwrap()["snapshot"]["activeRequests"], 0);
    }
}
