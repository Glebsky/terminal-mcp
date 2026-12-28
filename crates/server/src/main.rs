#![forbid(unsafe_code)]
mod access;
mod approval;
mod browser;
mod checks;
mod cimd;
mod command_risk;
mod consult;
mod control;
mod files;
mod gate;
mod grant;
mod handler;
mod input;
mod jobs;
mod legacy;
mod oauth;
mod preview;
mod providers;
mod room_store;
mod rooms;
mod settings;
mod spend;
mod terminal;
mod tunnel;
mod worker;
mod worker_browser;
mod worker_files;
mod worker_shell;
mod workers;

use axum::{
    Json, Router,
    body::{Body, HttpBody, to_bytes},
    extract::{Request, State},
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use mcp_terminal_core::SERVER_NAME;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde_json::{Value, json};
use std::{future::IntoFuture, io, process::ExitCode, time::Duration};
use tokio_util::sync::CancellationToken;
use tower_http::limit::RequestBodyLimitLayer;

struct Failure {
    code: &'static str,
    port: u16,
    message: &'static str,
}
async fn health() -> Json<Value> {
    Json(json!({"status":"ok","server":SERVER_NAME,"version":env!("CARGO_PKG_VERSION")}))
}
/// The largest request taken, as the reference counts it: a file of `MAX_FILE_BYTES` in base64 with room
/// for the rest of the message, and never less than 2 MB.
fn body_limit(max_file_bytes: u64) -> usize {
    let encoded = max_file_bytes.saturating_mul(4).div_ceil(3);
    let limit = encoded.saturating_add(256 * 1024).max(2 * 1024 * 1024);
    usize::try_from(limit).unwrap_or(usize::MAX)
}
// Only fixed labels can reach the desktop, including for unrecognized tool names.
fn label(bytes: &[u8]) -> Option<(&'static str, Option<&'static str>)> {
    let msg: Value = serde_json::from_slice(bytes).ok()?;
    if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return None;
    }
    let method = msg.get("method")?.as_str()?;
    let operation = match method {
        // A call is counted under the fixed name of a tool this server has, never under the caller's text.
        "tools/call" => {
            let asked = msg.pointer("/params/name").and_then(Value::as_str);
            mcp_terminal_core::NATIVE_TOOLS
                .iter()
                .copied()
                .find(|tool| Some(*tool) == asked)
                .unwrap_or("tools/call")
        }
        "tools/list" => "tools/list",
        "initialize" => "initialize",
        "notifications/initialized" => "notifications/initialized",
        "server/discover" => "server/discover",
        "ping" => "ping",
        _ => "other MCP request",
    };
    // Self-description applies to this RPC only. Never infer an identity from IP, UA or a shared key.
    let legacy_info = (method == "initialize")
        .then(|| msg.pointer("/params/clientInfo/name"))
        .flatten();
    let name = legacy_info
        .or_else(|| msg.pointer("/params/_meta/io.modelcontextprotocol~1clientInfo/name"))
        .and_then(Value::as_str);
    let known = [
        ("cursor", "Cursor"),
        ("clickup", "ClickUp"),
        ("notion", "Notion"),
        ("notion-agent", "Notion"),
        ("claude-desktop", "Claude Desktop"),
        ("claude-code", "Claude Code"),
        ("codex", "Codex"),
        ("vscode", "VS Code"),
        ("visual studio code", "VS Code"),
        ("gemini-cli", "Gemini CLI"),
        ("chatgpt", "ChatGPT"),
    ];
    let declared = name.and_then(|n| {
        known
            .iter()
            .find(|(id, _)| n.eq_ignore_ascii_case(id))
            .map(|(_, label)| *label)
    });
    Some((operation, declared))
}
async fn observe(State(m): State<control::Monitor>, req: Request, next: Next) -> Response {
    // One JSON-RPC message per POST on either route; everything else passes through unmeasured.
    let (route, transport) = match (req.method(), req.uri().path()) {
        (&Method::POST, "/mcp") => ("POST /mcp", "stateless-http"),
        (&Method::POST, "/messages") => ("POST /messages", "legacy-sse"),
        _ => return next.run(req).await,
    };
    let Some(gen_id) = m.generation() else {
        return next.run(req).await;
    };
    let (parts, body) = req.into_parts();
    // The size limit is the layer outside this one: a body that is too large fails to be read here.
    let bytes = match to_bytes(body, usize::MAX).await {
        Ok(b) => b,
        Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    // An authorized body that is not a JSON-RPC message, or is not offered as JSON, is still traffic:
    // counted under the route itself, as the TS monitor labels a body without a method.
    let message = legacy::is_json(parts.headers.get(header::CONTENT_TYPE))
        .then(|| label(&bytes))
        .flatten();
    let (op, name) = message.unwrap_or((route, None));
    let observation = m
        .begin(gen_id, op, bytes.len() as u64, transport)
        .map(|ticket| (ticket, name));
    // R2c: the message belongs to the stream its address names, or to the name it declares.
    let visit = m.arrive(transport, legacy::session_of(parts.uri.query()), name);
    let response = next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await;
    if let Some((observation, declared)) = observation {
        // R1 config emits finite JSON responses: exact SDK body size, not a claimed Content-Length.
        // Keep any future streaming body untouched, marking it unmeasured instead of guessing.
        observation.finish(
            response.body().size_hint().exact(),
            response.status().is_success(),
            declared,
        );
    }
    visit.finish(response.status().is_success());
    response
}
async fn run() -> Result<(), Failure> {
    let settings = gate::Settings::read().map_err(|message| Failure {
        code: "INVALID_CONFIG",
        port: 0,
        message,
    })?;
    let port = settings.port;
    let host = settings.host.clone();
    let fail = |message| Failure {
        code: "START_FAILED",
        port,
        message,
    };
    let body_limit = body_limit(settings.files.max_bytes());
    let mode_line = settings.files.mode_line();
    let stop = CancellationToken::new();
    // SPEC-013: only a shell that holds the control pipe can answer.
    let shell = std::env::var("MCP_CONTROL").as_deref() == Ok("stdio");
    let approvals = approval::Approvals::new(settings.approvals, shell, stop.clone());
    let tools = handler::NativeTools::new(settings.files)
        .map_err(|_| fail("Cannot build the native tool catalog"))?
        .with_approvals(approvals.clone())
        .with_access(settings.gate.access.clone());
    let files = tools.files_handle();
    let access = settings.gate.access.clone();
    access.attach(files.clone());
    // SPEC-021: the rooms of agents, kept on disk (second slice); their tools only with SWARM=on.
    let rooms = std::sync::Arc::new(rooms::Rooms::open(
        access.clone(),
        settings.gate.swarm,
        Box::new(room_store::Folder::new(room_store::default_dir())),
    ));
    rooms.set_subagents(settings.gate.subagents);
    rooms.start_sweeper();
    // SPEC-021-rooms-4: the commands of the owner check every report; the rooms hear only how a check ended.
    rooms.on_check(checks::runner(
        files.clone(),
        std::sync::Arc::downgrade(&rooms),
        stop.clone(),
    ));
    let tools = if settings.gate.swarm {
        tools.with_rooms(rooms.clone())
    } else {
        tools
    };
    // SPEC-022 FR-2: the providers of the owner; their keys are in the Credential Manager.
    let providers = std::sync::Arc::new(providers::Providers::open(
        providers::default_file(),
        std::env::var("MCP_PROVIDER_KEYS_TAG").ok(),
    ));
    let tools = if settings.gate.subagents {
        tools.with_providers(providers.clone())
    } else {
        tools
    };
    // SPEC-016, second slice: background jobs and read_image; every job ends with the server.
    let tools = if files.v2() {
        let jobs = std::sync::Arc::new(jobs::Jobs::new(stop.clone()));
        // SPEC-021-rooms-2 FR-17: a seat that ends takes the background jobs of its token with it.
        let ending = jobs.clone();
        rooms.on_release(move |token| {
            ending.stop_owner(&format!("token:{token}"));
            // FR-17: the browser context of the seat goes with it.
            let token = token.to_owned();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move { browser::release(&token).await });
            }
        });
        tools.with_jobs(jobs)
    } else {
        tools
    };
    // SPEC-015, second slice: the server is its own authorization server.
    let oauth = if settings.gate.oauth {
        let dir = access::default_dir().ok_or_else(|| fail("OAUTH=on needs LOCALAPPDATA"))?;
        Some(
            oauth::OAuth::open(
                dir,
                access.clone(),
                approvals.clone(),
                files.clone(),
                settings.gate.cimd,
            )
            .map_err(&fail)?,
        )
    } else {
        None
    };
    let monitor = control::Monitor::new();
    let legacy = legacy::Legacy::new(
        tools.clone(),
        monitor.clone(),
        stop.clone(),
        settings.streams,
        body_limit,
    );
    let options = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        // Host is judged by the outer gate, with the patterns of ALLOWED_HOSTS.
        .disable_allowed_hosts()
        .with_cancellation_token(stop.child_token());
    let svc: StreamableHttpService<handler::NativeTools, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(tools.clone()), Default::default(), options);
    let root = settings.root.clone();
    let hosts = settings.gate.hosts.clone();
    let gate = settings.gate.with_streams(legacy.clone());
    let mut app = Router::new()
        .route("/", get(move || async move { Json(root) }))
        .route("/health", get(health))
        // Clients that predate Streamable HTTP: one event stream per session, messages posted beside it.
        .route("/sse", get(legacy::open))
        .route("/messages", post(legacy::accept))
        .with_state(legacy)
        // SPEC-011 R4a AC10: a cancel is read before rmcp, which serves /mcp without sessions.
        .nest_service(
            "/mcp",
            Router::new()
                .fallback_service(svc)
                .layer(middleware::from_fn(handler::read_cancels)),
        );
    if let Some(o) = oauth {
        app = app.merge(oauth::routes(o));
    }
    let app = app
        // The outer gate and size limit run BEFORE observation, including all refusal paths.
        .layer(middleware::from_fn_with_state(monitor.clone(), observe))
        .layer(RequestBodyLimitLayer::new(body_limit))
        .layer(middleware::from_fn_with_state(gate, gate::authorize));
    let socket = tokio::net::TcpListener::bind((host.as_str(), port))
        .await
        .map_err(|e| Failure {
            code: if e.kind() == io::ErrorKind::AddrInUse {
                "EADDRINUSE"
            } else {
                "LISTEN_FAILED"
            },
            port,
            message: "Cannot bind local HTTP listener",
        })?;
    // SPEC-014 FR-5: old records go every hour while the server runs.
    if files.history().on() {
        let sweeping = files.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(3600));
                sweeping.history().sweep();
            }
        });
    }
    control::watch_parent(
        stop.clone(),
        monitor.clone(),
        approvals,
        files,
        access,
        rooms,
        providers,
    )
    .map_err(|_| fail("Cannot watch the desktop control pipe"))?;
    println!("MCP Terminal listening on http://{host}:{port}/mcp");
    println!("{mode_line}");
    control::emit(json!({"type":"server:ready"}))
        .map_err(|_| fail("Desktop control output closed"))?;
    // The tunnel tells its own state, `disabled` for none, as the reference's `startTunnel` does.
    let tunnel = tunnel::start(settings.tunnel, hosts, stop.child_token());
    monitor
        .start_reporter(stop.clone())
        .map_err(|_| fail("Cannot start the desktop monitor"))?;
    let serve = axum::serve(socket, app)
        .with_graceful_shutdown(stop.clone().cancelled_owned())
        .into_future();
    tokio::pin!(serve);
    let ended = tokio::select! {
        result=&mut serve => result.map_err(|_|fail("HTTP listener stopped unexpectedly")),
        _=stop.cancelled() => match tokio::time::timeout(Duration::from_secs(3),&mut serve).await {
            Ok(result)=>result.map_err(|_|fail("HTTP listener failed during shutdown")),
            Err(_)=>Ok(()), // Drop the listener and remaining connections on process exit, like the TS grace bound.
        }
    };
    // The public connector is closed too, its program ended and `disabled` told.
    stop.cancel();
    tunnel.finish().await;
    let _ = tokio::time::timeout(Duration::from_secs(5), browser::shutdown()).await;
    ended
}
fn main() -> ExitCode {
    let built = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let Ok(runtime) = built else {
        eprintln!("START_FAILED: Cannot start the runtime");
        return ExitCode::FAILURE;
    };
    let ended = runtime.block_on(run());
    // A tool call that is still at work is not waited for: the grace bound of `run` was all it had,
    // as in the reference, which leaves when its bound is over. Dropping the runtime would wait.
    runtime.shutdown_background();
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if std::env::var("MCP_CONTROL").as_deref() == Ok("stdio") {
                let _ = control::emit(
                    json!({"type":"server:error","code":e.code,"port":e.port,"message":e.message}),
                );
            }
            eprintln!("{}: {}", e.code, e.message);
            ExitCode::FAILURE
        }
    }
}
#[cfg(test)]
mod limit_tests {
    use super::body_limit;
    #[test]
    fn the_largest_request_is_counted_as_the_reference_counts_it() {
        // Math.max(2 * 1024 * 1024, Math.ceil((maxFileBytes * 4) / 3) + 256 * 1024)
        assert_eq!(body_limit(64), 2 * 1024 * 1024);
        assert_eq!(body_limit(1_376_256), 2 * 1024 * 1024);
        assert_eq!(body_limit(1_376_257), 2 * 1024 * 1024 + 2);
        assert_eq!(body_limit(10_485_760), 13_981_014 + 256 * 1024);
    }
}
