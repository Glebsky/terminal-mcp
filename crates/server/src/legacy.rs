//! Legacy HTTP+SSE transport for clients that predate Streamable HTTP: `GET /sse` opens one session's
//! event stream and names its `POST /messages` endpoint; every reply travels on that stream.
//! Reference: `src/server.ts` with the TS SDK `SSEServerTransport`. The gate has already run.
use crate::{control::Monitor, handler::NativeTools};
use axum::{
    Json,
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use http_body::Frame;
use rmcp::{
    RoleServer, ServiceExt,
    model::{ClientJsonRpcMessage, ServerJsonRpcMessage},
    transport::{Transport, common::server_side_http::session_id},
};
use serde_json::json;
use std::{
    collections::HashMap,
    convert::Infallible,
    fmt,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    task::{Context, Poll},
};
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

/// Monitor label of a stream and of every frame written to it, as in the TS monitor.
const STREAM: &str = "GET /sse";
/// Messages one session may have waiting in either direction before the sender has to wait.
const QUEUE: usize = 64;
const FULL: &str = "Too many active SSE sessions";
const GONE: &str = "SSE session not found or expired";

struct Session {
    inbox: mpsc::Sender<ClientJsonRpcMessage>,
    stop: CancellationToken,
}
struct Shared {
    tools: NativeTools,
    monitor: Monitor,
    stop: CancellationToken,
    limit: usize,
    body_limit: usize,
    sessions: Mutex<HashMap<Arc<str>, Session>>,
}
#[derive(Clone)]
pub struct Legacy(Arc<Shared>);

impl Legacy {
    pub fn new(
        tools: NativeTools,
        monitor: Monitor,
        stop: CancellationToken,
        limit: usize,
        body_limit: usize,
    ) -> Self {
        Self(Arc::new(Shared {
            tools,
            monitor,
            stop,
            limit,
            body_limit,
            sessions: Mutex::default(),
        }))
    }
    fn sessions(&self) -> MutexGuard<'_, HashMap<Arc<str>, Session>> {
        self.0.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Whether a stream of this id is open now.
    pub fn has(&self, id: &str) -> bool {
        self.sessions().contains_key(id)
    }
    fn inbox(&self, id: &str) -> Option<mpsc::Sender<ClientJsonRpcMessage>> {
        self.sessions().get(id).map(|session| session.inbox.clone())
    }
    /// The client leaving, the service ending and shutdown can each report the end of one session.
    fn retire(&self, id: &str) {
        let mut sessions = self.sessions();
        let Some(session) = sessions.remove(id) else {
            return;
        };
        self.0.monitor.streams(sessions.len());
        self.0.monitor.stream_closed(id);
        drop(sessions);
        session.stop.cancel();
    }
}

fn refuse(code: StatusCode, message: &'static str) -> Response {
    (code, Json(json!({ "error": message }))).into_response()
}

/// `GET /sse`: one stream, one session, one service instance.
pub async fn open(
    State(legacy): State<Legacy>,
    principal: Option<axum::Extension<crate::access::Principal>>,
) -> Response {
    let id = session_id();
    let stop = legacy.0.stop.child_token();
    let (inbox, requests) = mpsc::channel(QUEUE);
    let (frames, outbox) = mpsc::channel(QUEUE);
    // As in the TS monitor, an authorized stream request is counted even when the limit refuses it.
    legacy.0.monitor.stream_request();
    {
        let mut sessions = legacy.sessions();
        if sessions.len() >= legacy.0.limit {
            drop(sessions);
            let size = json!({ "error": FULL }).to_string().len();
            legacy.0.monitor.stream_sent(STREAM, size as u64);
            return refuse(StatusCode::SERVICE_UNAVAILABLE, FULL);
        }
        let session = Session {
            inbox,
            stop: stop.clone(),
        };
        sessions.insert(id.clone(), session);
        legacy.0.monitor.streams(sessions.len());
        legacy.0.monitor.stream_opened(&id);
    }
    let (registry, tools, key, ended) = (
        legacy.clone(),
        legacy
            .0
            .tools
            .session()
            .with_principal(principal.map(|p| p.0)),
        id.clone(),
        stop.clone(),
    );
    tokio::spawn(async move {
        let transport = Channel { requests, frames };
        if let Ok(running) = tools.serve_with_ct(transport, ended).await {
            let _ = running.waiting().await;
        }
        registry.retire(&key);
    });
    let endpoint = format!("event: endpoint\ndata: /messages?sessionId={id}\n\n");
    let events = Events {
        first: Some(Bytes::from(endpoint)),
        frames: outbox,
        stopped: Box::pin(stop.cancelled_owned()),
        session: Guard { legacy, id },
    };
    let headers = [
        (header::CONTENT_TYPE, "text/event-stream"),
        (header::CACHE_CONTROL, "no-cache, no-transform"),
    ];
    (headers, Body::new(events)).into_response()
}

/// `POST /messages?sessionId=...`: hand one JSON-RPC message to its session. The reply is not here.
pub async fn accept(State(legacy): State<Legacy>, request: Request) -> Response {
    let Some(inbox) = session_of(request.uri().query()).and_then(|id| legacy.inbox(id)) else {
        return refuse(StatusCode::NOT_FOUND, GONE);
    };
    if !is_json(request.headers().get(header::CONTENT_TYPE)) {
        return (StatusCode::BAD_REQUEST, "Unsupported content-type").into_response();
    }
    let Ok(bytes) = to_bytes(request.into_body(), legacy.0.body_limit).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    // The TS SDK repeats the rejected body in this text. A refusal here carries no client input.
    let Ok(message) = serde_json::from_slice::<ClientJsonRpcMessage>(&bytes) else {
        return (StatusCode::BAD_REQUEST, "Invalid message").into_response();
    };
    match inbox.send(message).await {
        Ok(()) => (StatusCode::ACCEPTED, "Accepted").into_response(),
        Err(_) => refuse(StatusCode::NOT_FOUND, GONE), // The session ended while this was in flight.
    }
}

/// Exactly one non-empty `sessionId` names a session; a repeated one names none.
pub fn session_of(query: Option<&str>) -> Option<&str> {
    let mut values = query?
        .split('&')
        .filter_map(|pair| pair.strip_prefix("sessionId="));
    let id = values.next()?;
    (values.next().is_none() && !id.is_empty()).then_some(id)
}

/// Whether a body is offered as JSON. The monitor asks the same before it reads a method from a body.
pub fn is_json(content_type: Option<&HeaderValue>) -> bool {
    content_type
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
}

/// The SDK's side of one session: it reads what `accept` queued and writes event-stream frames.
struct Channel {
    requests: mpsc::Receiver<ClientJsonRpcMessage>,
    frames: mpsc::Sender<Bytes>,
}
#[derive(Debug)]
struct Closed;
impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the legacy event stream is closed")
    }
}
impl std::error::Error for Closed {}

impl Transport<RoleServer> for Channel {
    type Error = Closed;
    fn send(
        &mut self,
        item: ServerJsonRpcMessage,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let frames = self.frames.clone();
        async move {
            // serde_json never emits a raw line break, so one message is always one `data:` line.
            let message = serde_json::to_string(&item).map_err(|_| Closed)?;
            let frame = Bytes::from(format!("event: message\ndata: {message}\n\n"));
            frames.send(frame).await.map_err(|_| Closed)
        }
    }
    async fn receive(&mut self) -> Option<ClientJsonRpcMessage> {
        self.requests.recv().await
    }
    async fn close(&mut self) -> Result<(), Self::Error> {
        self.requests.close();
        Ok(())
    }
}

/// Retires the session when the response body is dropped, which is how a client disconnect shows up.
struct Guard {
    legacy: Legacy,
    id: Arc<str>,
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.legacy.retire(&self.id);
    }
}
struct Events {
    first: Option<Bytes>,
    frames: mpsc::Receiver<Bytes>,
    stopped: Pin<Box<WaitForCancellationFutureOwned>>,
    session: Guard,
}
impl http_body::Body for Events {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let this = self.get_mut();
        let next = match this.first.take() {
            Some(endpoint) => Some(endpoint),
            // Queued replies go out before the stream ends, so a final error still reaches the client.
            None => match this.frames.poll_recv(cx) {
                Poll::Ready(frame) => frame,
                Poll::Pending => match this.stopped.as_mut().poll(cx) {
                    Poll::Ready(()) => None,
                    Poll::Pending => return Poll::Pending,
                },
            },
        };
        Poll::Ready(next.map(|frame| {
            let monitor = &this.session.legacy.0.monitor;
            monitor.stream_sent(STREAM, frame.len() as u64);
            Ok(Frame::data(frame))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_one_non_empty_session_id_names_a_session() {
        assert_eq!(session_of(Some("sessionId=abc")), Some("abc"));
        assert_eq!(session_of(Some("x=1&sessionId=abc&y=2")), Some("abc"));
        for none in [
            None,
            Some(""),
            Some("sessionId="),
            Some("sessionId"),
            Some("SessionId=abc"),
            Some("sessionId=abc&sessionId=abc"),
            Some("sessionId=abc&sessionId=other"),
        ] {
            assert_eq!(session_of(none), None, "{none:?}");
        }
    }
    #[test]
    fn only_a_json_media_type_carries_a_message() {
        let json = |text: &'static str| is_json(Some(&HeaderValue::from_static(text)));
        assert!(json("application/json"));
        assert!(json("Application/JSON; charset=utf-8"));
        assert!(!json("text/plain"));
        assert!(!json("application/jsonx"));
        assert!(!is_json(None));
    }
}
