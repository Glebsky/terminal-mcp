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
            *w = Window {
                enabled,
                generation: w.generation.wrapping_add(1),
                streams: w.streams,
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
                    if let Some(frame) = m.snapshot() {
                        if emit(frame).is_err() {
                            stop.cancel();
                            break;
                        }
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

fn read_until_stop(mut input: impl Read, mut set_monitor: impl FnMut(bool)) {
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
                if !discard {
                    if let Ok(v) = serde_json::from_slice::<Value>(&line) {
                        match v.get("type").and_then(Value::as_str) {
                            Some("shutdown") => return,
                            Some("monitor:set") => {
                                if let Some(enabled) = v.get("enabled").and_then(Value::as_bool) {
                                    set_monitor(enabled);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                line.clear();
                discard = false;
            } else if !discard {
                if line.len() < 4096 {
                    line.push(byte)
                } else {
                    discard = true;
                    line.clear();
                }
            }
        }
    }
}

pub fn watch_parent(stop: CancellationToken, monitor: Monitor) -> io::Result<()> {
    std::thread::Builder::new()
        .name("desktop-control".into())
        .spawn(move || {
            read_until_stop(io::stdin().lock(), |on| monitor.set(on));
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
    #[test]
    fn malformed_and_oversized_lines_do_not_become_commands() {
        let mut bytes = vec![b' '; 4300];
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
        read_until_stop(&mut input, |_| panic!("unexpected monitor command"));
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
