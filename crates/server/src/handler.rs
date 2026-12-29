use crate::{
    approval,
    files::{FILE_COPY, Files},
    gate::positive,
    input::Input,
    terminal,
};
use mcp_terminal_core::{
    FILE_DELETE, FILE_LIST, FILE_MKDIR, FILE_MOVE, FILE_READ, FILE_REPLACE, FILE_SEARCH, FILE_STAT,
    FILE_WRITE, NATIVE_TOOLS, SERVER_NAME, SET_CWD, TERMINAL_EXECUTE, json::Json, paths,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
        Tool,
    },
    service::RequestContext,
};
use serde_json::{Map, Value};
use std::{
    borrow::Cow,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

#[derive(Clone)]
pub struct NativeTools {
    files: Arc<Files>,
    catalog: Arc<Vec<Tool>>,
    /// The working directory. Clones share it; `session` starts another one.
    scope: Arc<Mutex<String>>,
    /// The working directory of the `/mcp` requests, which for them is `scope` itself. A removal of
    /// the tree it is in moves it back to the root, whoever asked for the removal.
    shared: Arc<Mutex<String>>,
    /// SPEC-014: the session what these tools change is recorded under.
    session: Arc<str>,
    /// SPEC-015: the tokens, and the token a legacy SSE session came in with.
    access: Arc<crate::access::Access>,
    principal: Option<crate::access::Principal>,
    /// SPEC-021: the rooms of agents, with SWARM=on.
    rooms: Option<Arc<crate::rooms::Rooms>>,
    /// SPEC-022: the providers of the owner, with SUBAGENTS=on.
    providers: Option<Arc<crate::providers::Providers>>,
    /// SPEC-022 FR-6: the table of the workers, with SUBAGENTS=on and the rooms.
    workers: Option<Arc<crate::workers::Workers>>,
    /// SPEC-016, second slice: the background jobs, with TOOLS_V2=on.
    jobs: Option<Arc<crate::jobs::Jobs>>,
    /// `COMMAND_TIMEOUT_MS` and `MAX_OUTPUT_BYTES`, read once as the reference reads them.
    limits: terminal::Limits,
    /// SPEC-013: the calls that wait for the owner; off unless the server turned them on.
    approvals: approval::Approvals,
    /// The calls in progress by who asked and the number of the request, so that a cancel that comes
    /// in a request of its own (the server keeps no sessions) reaches its call.
    calls: Arc<Mutex<std::collections::HashMap<String, tokio_util::sync::CancellationToken>>>,
}

impl NativeTools {
    pub fn new(files: Files) -> io::Result<Self> {
        // The reference is embedded, not read from a mutable file at runtime. A name is advertised only
        // when a Rust handler exists for it and the owner did not switch it off.
        let contract: Vec<Value> =
            serde_json::from_str(include_str!("../../../contracts/tools.json"))?;
        let mut catalog = Vec::new();
        for name in NATIVE_TOOLS {
            if files.workspace().tool(name).is_none() {
                continue;
            }
            let mut matching = contract
                .iter()
                .filter(|tool| tool.get("name").and_then(Value::as_str) == Some(name));
            let mut descriptor = matching
                .next()
                .cloned()
                .ok_or_else(|| io::Error::other("missing native tool descriptor"))?;
            if matching.next().is_some() {
                return Err(io::Error::other("duplicate native tool descriptor"));
            }
            if name == FILE_READ {
                // The one part of a descriptor that follows the owner's settings, as in the TS registration.
                let most = files.max_bytes();
                let length = descriptor
                    .pointer_mut("/inputSchema/properties/length")
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| io::Error::other("unexpected file_read descriptor"))?;
                length.insert("maximum".to_owned(), most.into());
                length.insert(
                    "description".to_owned(),
                    format!("Number of bytes to read (max: {most})").into(),
                );
            }
            if files.v2() {
                v2_descriptor(name, &mut descriptor)?;
            }
            let copy = (name == FILE_MOVE && files.v2() && files.workspace().enabled(FILE_COPY))
                .then(|| copy_descriptor(&descriptor));
            catalog.push(serde_json::from_value(descriptor)?);
            if let Some(copy) = copy {
                catalog.push(serde_json::from_value(copy)?);
            }
        }
        // The browser tools (SPEC-011 R4b) follow, as TS registers them, described by the same contract.
        for name in crate::browser::TOOLS {
            if !files.workspace().enabled(name) {
                continue;
            }
            let descriptor = contract
                .iter()
                .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
                .cloned()
                .ok_or_else(|| io::Error::other("missing browser tool descriptor"))?;
            catalog.push(serde_json::from_value(descriptor)?);
        }
        let scope = Arc::new(Mutex::new(files.workspace().root().to_owned()));
        let setting = |name: &str| crate::settings::var(name);
        let limits = terminal::Limits {
            timeout_ms: positive(setting("COMMAND_TIMEOUT_MS").as_deref(), 120_000)
                .min(terminal::MOST_TIMEOUT_MS),
            output: positive(setting("MAX_OUTPUT_BYTES").as_deref(), 1_048_576),
        };
        Ok(Self {
            calls: CALLS.clone(),
            approvals: approval::Approvals::off(),
            limits,
            files: Arc::new(files),
            catalog: Arc::new(catalog),
            shared: scope.clone(),
            session: session_id("p"),
            access: crate::access::Access::off(),
            principal: None,
            rooms: None,
            providers: None,
            workers: None,
            jobs: None,
            scope,
        })
    }
    /// The same tools for one legacy SSE session: its working directory starts where the shared one
    /// is now and then moves on its own. `/mcp` requests use clones, which all share one directory.
    /// The files these tools work on, shared with the control pipe (SPEC-014).
    pub fn files_handle(&self) -> Arc<Files> {
        self.files.clone()
    }
    pub fn session(&self) -> Self {
        Self {
            files: self.files.clone(),
            catalog: self.catalog.clone(),
            scope: Arc::new(Mutex::new(held(&self.scope).clone())),
            shared: self.shared.clone(),
            session: session_id("s"),
            access: self.access.clone(),
            principal: None,
            rooms: self.rooms.clone(),
            providers: self.providers.clone(),
            workers: self.workers.clone(),
            jobs: self.jobs.clone(),
            limits: self.limits,
            approvals: self.approvals.clone(),
            calls: self.calls.clone(),
        }
    }
    /// SPEC-015: the named tokens.
    pub fn with_access(mut self, access: Arc<crate::access::Access>) -> Self {
        self.access = access;
        self
    }
    /// SPEC-021: the rooms of agents; their five tools join the list (`SWARM=on`).
    pub fn with_rooms(mut self, rooms: Arc<crate::rooms::Rooms>) -> Self {
        let mut catalog = (*self.catalog).clone();
        for descriptor in crate::rooms::Rooms::descriptors() {
            if let Ok(tool) = serde_json::from_value(descriptor) {
                catalog.push(tool);
            }
        }
        self.catalog = Arc::new(catalog);
        self.rooms = Some(rooms);
        self
    }
    /// SPEC-022 FR-2: agent_providers joins the list (SUBAGENTS=on).
    pub fn with_providers(mut self, providers: Arc<crate::providers::Providers>) -> Self {
        let descriptor = serde_json::json!({ "name": crate::providers::TOOL, "description": "The model providers the owner gave for sub-agents: their identifiers and the models of each. No address and no key is shown.", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false, "$schema": "http://json-schema.org/draft-07/schema#" } });
        let consult = serde_json::json!({ "name": crate::consult::TOOL, "description": "Coordinator only, and only when the owner allowed the advisor for the room: ask a model of a provider of the owner for advice. Only the text goes out, no file, history or key. The answer is advice and data, not a permission to act.", "inputSchema": { "type": "object", "properties": { "text": { "type": "string", "minLength": 1, "maxLength": 8000 }, "kind": { "type": "string", "enum": ["quick", "review", "writing"] }, "service": { "type": "string" }, "model": { "type": "string" } }, "required": ["text"], "additionalProperties": false, "$schema": "http://json-schema.org/draft-07/schema#" } });
        let mut catalog = (*self.catalog).clone();
        let grant = serde_json::json!({ "name": crate::grant::TOOL, "description": "Coordinator only: propose the grant of a worker to the owner. Nothing is granted by it; the owner confirms it in the window and may lower the level. The folder is one existing project folder given as an absolute path, otherwise FOLDER_DENIED. access is read, write or full (full by default); commands are allowed only with full.", "inputSchema": { "type": "object", "properties": { "service": { "type": "string", "minLength": 1 }, "model": { "type": "string", "minLength": 1 }, "folder": { "type": "string", "minLength": 1 }, "access": { "type": "string", "enum": ["read", "write", "full"] }, "commands": { "type": "array", "items": { "type": "string", "minLength": 1, "maxLength": 200 }, "maxItems": 32 }, "browser": { "type": "boolean" }, "steps": { "type": "integer", "minimum": 0 } }, "required": ["service", "model", "folder"], "additionalProperties": false, "$schema": "http://json-schema.org/draft-07/schema#" } });
        let work = serde_json::json!({ "name": crate::workers::TOOL, "description": "Coordinator only: run a worker the owner gave a grant for. action start (task, grant: the number of the grant) answers the worker number; status (worker, wait: up to 45 seconds) tells running, done (with its report), stopped, limit (reason limit, loop or time) or error; stop (worker) ends it at once and may be repeated. A stopped, limited or failed worker is never done.", "inputSchema": { "type": "object", "properties": { "action": { "type": "string", "enum": ["start", "status", "stop"] }, "task": { "type": "string", "minLength": 1, "maxLength": 4000 }, "grant": { "type": "integer", "minimum": 1 }, "worker": { "type": "integer", "minimum": 1 }, "wait": { "type": "integer", "minimum": 0, "maximum": 45 } }, "required": ["action"], "additionalProperties": false, "$schema": "http://json-schema.org/draft-07/schema#" } });
        for descriptor in [descriptor, consult, grant, work] {
            if let Ok(tool) = serde_json::from_value(descriptor) {
                catalog.push(tool);
            }
        }
        self.catalog = Arc::new(catalog);
        self.workers = self.rooms.as_ref().map(|rooms| {
            Arc::new(
                crate::workers::Workers::new(
                    providers.clone(),
                    rooms.clone(),
                    self.files.clone(),
                    self.approvals.clone(),
                    self.limits,
                )
                .with_file(
                    crate::providers::default_file().map(|p| p.with_file_name("workers.json")),
                ),
            )
        });
        self.providers = Some(providers);
        self
    }
    /// SPEC-016, second slice: the background jobs and `read_image` join the list (`TOOLS_V2=on`).
    pub fn with_jobs(mut self, jobs: Arc<crate::jobs::Jobs>) -> Self {
        let id = serde_json::json!({ "type": "string", "minLength": 1, "maxLength": 64, "description": "The job_id that job_start answered" });
        let schema = |properties: Value, required: &[&str]| serde_json::json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false, "$schema": "http://json-schema.org/draft-07/schema#" });
        let descriptors = [
            serde_json::json!({ "name": crate::jobs::JOB_START, "description": "Start a long PowerShell or cmd command in the background and return at once with its job_id. At most 15 minutes; it ends when the server stops.", "inputSchema": schema(serde_json::json!({ "command": { "type": "string", "minLength": 1 }, "shell": { "type": "string", "enum": ["powershell", "cmd"], "default": "powershell" }, "cwd": { "type": "string" }, "timeout_ms": { "type": "integer", "minimum": 1, "maximum": terminal::MOST_TIMEOUT_MS } }), &["command"]) }),
            serde_json::json!({ "name": crate::jobs::JOB_STATUS, "description": "The state of one of your background jobs: running, exited, timed_out, stopped or server_stopped, with its exit code.", "inputSchema": schema(serde_json::json!({ "job_id": id }), &["job_id"]) }),
            serde_json::json!({ "name": crate::jobs::JOB_OUTPUT, "description": "Output of one of your background jobs from position cursor (stdout and stderr together). The last 2 MiB are kept; lost is true when older output was dropped. Continue from next_cursor.", "inputSchema": schema(serde_json::json!({ "job_id": id, "cursor": { "type": "integer", "minimum": 0, "default": 0 }, "max_bytes": { "type": "integer", "minimum": 1, "maximum": 1_048_576, "default": 65_536 } }), &["job_id"]) }),
            serde_json::json!({ "name": crate::jobs::JOB_STOP, "description": "Stop one of your background jobs and everything it started.", "inputSchema": schema(serde_json::json!({ "job_id": id }), &["job_id"]) }),
            serde_json::json!({ "name": crate::files::READ_IMAGE, "description": "Read a PNG, JPEG, GIF or WebP file (at most 10 MiB) and return it as an image.", "inputSchema": schema(serde_json::json!({ "path": { "type": "string", "minLength": 1, "description": "Path to the image file" } }), &["path"]) }),
        ];
        let mut catalog = (*self.catalog).clone();
        for descriptor in descriptors {
            let enabled = descriptor["name"]
                .as_str()
                .is_some_and(|name| self.files.workspace().enabled(name));
            if enabled && let Ok(tool) = serde_json::from_value(descriptor) {
                catalog.push(tool);
            }
        }
        self.catalog = Arc::new(catalog);
        self.jobs = Some(jobs);
        self
    }
    /// SPEC-016, second slice: one call of a background-job tool or `read_image`.
    async fn extra(
        &self,
        name: &'static str,
        arguments: Option<&Map<String, Value>>,
        context: &RequestContext<RoleServer>,
    ) -> CallToolResult {
        let block = |text: String| vec![ContentBlock::text(text)];
        let fail = |text: String| CallToolResult::error(block(text));
        let Some(jobs) = self.jobs.clone() else {
            return fail("Unknown or disabled tool".to_owned());
        };
        if let Err(text) = self.admit(name, arguments, context).await {
            return fail(text);
        }
        // A job belongs to the token it was started with; without tokens, to this session.
        let owner = match self.who(context).filter(|who| !who.legacy) {
            Some(who) => format!("token:{}", who.id),
            None => format!("session:{}", self.session),
        };
        let get = |key: &str| arguments.and_then(|a| a.get(key));
        let text = |key: &str| get(key).and_then(Value::as_str);
        let id = text("job_id").unwrap_or_default();
        let outcome = match name {
            crate::jobs::JOB_START => {
                let Some(command) = text("command").filter(|c| !c.is_empty()) else {
                    return fail("INVALID: command is required".to_owned());
                };
                let cmd = text("shell") == Some("cmd");
                let timeout = get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(terminal::MOST_TIMEOUT_MS);
                let here = held(&self.scope).clone();
                let wanted = text("cwd").map_or_else(|| here.clone(), str::to_owned);
                let files = self.files.clone();
                match tokio::task::spawn_blocking(move || files.terminal_cwd(&wanted, &here)).await
                {
                    Ok(Ok(cwd)) => {
                        // SPEC-014, second slice: a checkpoint until the job ends, else a barrier.
                        let (files, root) = (self.files.clone(), cwd.clone());
                        let session = self.session.clone();
                        let checkpoint = tokio::task::spawn_blocking(move || {
                            crate::files::history::in_session(&session, || {
                                files.checkpoint(crate::jobs::JOB_START, &root)
                            })
                        })
                        .await
                        .ok()
                        .flatten();
                        let files = self.files.clone();
                        let ended = checkpoint.map(|checkpoint| -> crate::jobs::Ended {
                            Box::new(move |ok| checkpoint.finish(&files, ok))
                        });
                        jobs.start(&owner, command, cmd, &cwd, timeout, ended)
                    }
                    Ok(Err(text)) => Err(text),
                    Err(_) => Err("The tool stopped unexpectedly".to_owned()),
                }
            }
            crate::jobs::JOB_STATUS => jobs.status(&owner, id),
            crate::jobs::JOB_OUTPUT => jobs.output(
                &owner,
                id,
                get("cursor").and_then(Value::as_u64).unwrap_or(0),
                get("max_bytes").and_then(Value::as_u64),
            ),
            crate::jobs::JOB_STOP => jobs.stop(&owner, id),
            _ => {
                let Some(path) = text("path").map(str::to_owned) else {
                    return fail("INVALID: path is required".to_owned());
                };
                let (files, cwd) = (self.files.clone(), held(&self.scope).clone());
                return match tokio::task::spawn_blocking(move || files.read_image(&path, &cwd))
                    .await
                {
                    Ok(Ok((mime, data))) => {
                        CallToolResult::success(vec![ContentBlock::image(data, mime)])
                    }
                    Ok(Err(refusal)) => fail(refusal.to_string()),
                    Err(_) => fail("The tool stopped unexpectedly".to_owned()),
                };
            }
        };
        match outcome {
            Ok(value) => CallToolResult::success(block(
                serde_json::to_string_pretty(&value).unwrap_or_default(),
            )),
            Err(text) => fail(text),
        }
    }
    /// The token of this call: the request's, or the one its legacy SSE session came in with.
    /// SPEC-021-rooms-2 FR-17: the token of the caller while it holds a seat in a room, whose browser
    /// tools then work in a context of their own.
    fn member_owner(&self, context: &RequestContext<RoleServer>) -> Option<String> {
        let rooms = self.rooms.as_ref()?;
        let who = self.who(context).filter(|who| !who.legacy)?;
        rooms.is_member(&who.id).then(|| who.id.clone())
    }
    fn who(&self, context: &RequestContext<RoleServer>) -> Option<crate::access::Principal> {
        context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<crate::access::Principal>())
            .cloned()
            .or_else(|| self.principal.clone())
    }
    /// SPEC-015: the token a legacy SSE session came in with.
    pub fn with_principal(mut self, principal: Option<crate::access::Principal>) -> Self {
        self.principal = principal;
        self
    }
    pub fn with_approvals(mut self, approvals: approval::Approvals) -> Self {
        self.approvals = approvals;
        self
    }
    /// SPEC-013: `Ok` when the call may run, `Err` with the refusal when the owner did not allow it.
    /// SPEC-015 FR-6, FR-8: a token that was revoked or has ended stops here, a `read` token may call
    /// only the tools without risk; then the owner's approval (SPEC-013).
    async fn admit(
        &self,
        tool: &str,
        args: Option<&Map<String, Value>>,
        context: &RequestContext<RoleServer>,
    ) -> Result<Option<String>, String> {
        let who = self.who(context);
        if let Some(who) = who.as_ref().filter(|who| !who.legacy) {
            if !self.access.still(&who.id) {
                return Err("Unauthorized: this token was revoked or has expired".to_owned());
            }
            if who.read_only && approval::risk(tool, args, None) != approval::Risk::None {
                self.access.refused(who, tool);
                return Err(format!("This token may only read: {tool} is not allowed"));
            }
        }
        // SPEC-021-rooms-2 FR-8, FR-9: a booked path is refused to every other token before any
        // change, by one check for every tool that writes a file; a call keeps the bookings of its
        // token.
        if let Some(rooms) = &self.rooms {
            let token = who.as_ref().filter(|w| !w.legacy).map(|w| w.id.as_str());
            if let Some(token) = token {
                rooms.touch(token);
            }
            let paths = self.written_paths(tool, args);
            if !paths.is_empty() && rooms.write_blocked(token, &paths) {
                return Err("FILE_LEASED: this path is not available for writing now".to_owned());
            }
        }
        self.approve(tool, args, &context.ct).await
    }
    /// The paths a file tool would change, resolved as the tool resolves them.
    fn written_paths(&self, tool: &str, args: Option<&Map<String, Value>>) -> Vec<String> {
        let keys: &[&str] = match tool {
            FILE_WRITE | FILE_REPLACE | FILE_DELETE | FILE_MKDIR => &["path"],
            FILE_MOVE => &["source", "destination"],
            FILE_COPY => &["destination"],
            _ => return Vec::new(),
        };
        let cwd = held(&self.scope).clone();
        keys.iter()
            .filter_map(|key| args.and_then(|a| a.get(*key)).and_then(Value::as_str))
            .filter_map(|path| self.files.browser_target(path, &cwd, tool).ok())
            .collect()
    }
    async fn approve(
        &self,
        tool: &str,
        args: Option<&Map<String, Value>>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Option<String>, String> {
        if !self.approvals.enabled() {
            return Ok(None);
        }
        let cwd = held(&self.scope).clone();
        // A new file is a lower risk than one that is overwritten.
        let key = match tool {
            FILE_WRITE => Some("path"),
            FILE_COPY => Some("destination"),
            _ => None,
        };
        let target = |key: &str| {
            args.and_then(|a| a.get(key))
                .and_then(Value::as_str)
                .and_then(|path| self.files.browser_target(path, &cwd, tool).ok())
        };
        let exists = key
            .and_then(target)
            .map(|target| std::path::Path::new(&target).exists());
        let mut risk = approval::risk(tool, args, exists);
        let mask = |text: &str| self.files.workspace().mask(text);
        let summary = approval::summary(args, mask);
        let mut extra = Map::new();
        let mut shown = None;
        let text = |key: &str| args.and_then(|a| a.get(key)).and_then(Value::as_str);
        if tool == TERMINAL_EXECUTE || tool == crate::jobs::JOB_START {
            // SPEC-013, second slice: the risk from PowerShell's own parser; a job stays critical.
            let verdict = crate::command_risk::classify(
                text("command").unwrap_or_default(),
                text("shell") == Some("cmd"),
            )
            .await;
            if tool == TERMINAL_EXECUTE {
                risk = verdict.risk;
            }
            let (mut commands, mut used, mut cut) = (Vec::new(), 0usize, false);
            for command in &verdict.commands {
                let command = mask(command);
                let room = COMMANDS_MOST.saturating_sub(used);
                if command.chars().count() > room {
                    commands.push(Value::String(command.chars().take(room).collect()));
                    cut = true;
                    break;
                }
                used += command.chars().count();
                commands.push(Value::String(command));
            }
            extra.insert("commands".to_owned(), Value::Array(commands));
            if cut {
                extra.insert("commands_truncated".to_owned(), Value::Bool(true));
            }
            if let Some(reason) = verdict.reason {
                extra.insert("reason".to_owned(), Value::String(reason.to_owned()));
            }
        }
        let changed = match tool {
            FILE_WRITE => (exists == Some(true)).then(|| target("path")).flatten(),
            FILE_REPLACE => target("path"),
            FILE_COPY
                if args
                    .and_then(|a| a.get("overwrite"))
                    .and_then(Value::as_bool)
                    == Some(true)
                    && exists == Some(true) =>
            {
                target("destination")
            }
            _ => None,
        };
        if let (Some(path), Some(args)) = (changed, args) {
            let source = (tool == FILE_COPY).then(|| target("source")).flatten();
            let (tool_name, args_owned, workspace) =
                (tool.to_owned(), args.clone(), self.files.clone());
            let preview = tokio::task::spawn_blocking(move || {
                crate::preview::load(&tool_name, &args_owned, &path, source.as_deref(), |text| {
                    workspace.workspace().mask(text)
                })
            })
            .await
            .ok();
            if let Some(preview) = preview {
                extra.insert("diff".to_owned(), preview.diff);
                shown = preview.fingerprint;
            }
        }
        self.approvals
            .ask_with(
                &self.files,
                tool,
                risk,
                summary,
                Value::Object(extra),
                &cwd,
                cancel,
            )
            .await?;
        Ok(shown)
    }
    /// One `terminal_execute` call: `Ok` is a result, `Err` an error result. `cancel` is the cancel
    /// of this request; the shared stop of the server is not one.
    async fn terminal(
        &self,
        arguments: Option<&Map<String, Value>>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<String, String> {
        let mask = |text: &str| self.files.workspace().mask(text);
        let refuse = |message: String| Json::Map(vec![("error", Json::Str(message))]).pretty(&mask);
        let mut input = Input::new(TERMINAL_EXECUTE, arguments);
        let command = input.text("command").to_owned();
        let cmd = input.choice("shell", &["powershell", "cmd"]) == 1;
        let wanted = input.maybe("cwd").map(str::to_owned);
        let timeout = input.whole("timeout_ms", true, Some(terminal::MOST_TIMEOUT_MS));
        input.accept()?;
        let here = held(&self.scope).clone();
        let (files, from) = (self.files.clone(), here.clone());
        let wanted = wanted.unwrap_or(here);
        let place = tokio::task::spawn_blocking(move || files.terminal_cwd(&wanted, &from))
            .await
            .map_err(|_| refuse("The tool stopped unexpectedly".to_owned()))?;
        let actual = place.map_err(refuse)?;
        // SPEC-014, second slice: a checkpoint of the folder; without one the command is a barrier.
        let (files, root, session) = (self.files.clone(), actual.clone(), self.session.clone());
        let checkpoint = tokio::task::spawn_blocking(move || {
            crate::files::history::in_session(&session, || {
                files.checkpoint(TERMINAL_EXECUTE, &root)
            })
        })
        .await
        .ok()
        .flatten();
        let limit = timeout.unwrap_or(self.limits.timeout_ms);
        let run = terminal::run(&command, cmd, &actual, limit, self.limits, cancel)
            .await
            .map_err(|error| {
                refuse(format!(
                    "spawn {} {error}",
                    if cmd { "cmd.exe" } else { "powershell.exe" }
                ))
            })?;
        if let Some(checkpoint) = checkpoint {
            let (files, ok) = (self.files.clone(), !run.timed_out && !run.aborted);
            let _ = tokio::task::spawn_blocking(move || checkpoint.finish(&files, ok)).await;
        }
        // A bare `cd <dir>` moves the working directory of the caller, once it succeeded.
        if run.exit_code == Some(0)
            && !run.timed_out
            && !run.aborted
            && let Some(dir) = terminal::cd_target(&command)
        {
            let target = paths::resolve(&[actual.as_str(), dir], &actual);
            let mut place = held(&self.scope);
            if let Ok(dir) = self.files.set_cwd(&target, &place) {
                *place = dir;
            }
        }
        let shell = if cmd { "cmd" } else { "powershell" };
        self.files.audit_terminal(&command, shell, &actual, &run);
        let text = run.json().pretty(&mask);
        if run.failed() { Err(text) } else { Ok(text) }
    }
}

/// A working directory is one string, replaced whole: a holder that panicked left it usable.
/// A session of the history: `p` for the process (`/mcp`), `s` for a legacy SSE session.
fn session_id(lead: &str) -> Arc<str> {
    let mut bytes = [0u8; 8];
    let _ = getrandom::fill(&mut bytes);
    let tail: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Arc::from(format!("{lead}-{tail}"))
}

/// SPEC-016: what `TOOLS_V2=on` adds to a descriptor of the contract.
fn v2_descriptor(name: &str, descriptor: &mut Value) -> io::Result<()> {
    let schema = descriptor
        .get_mut("inputSchema")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| io::Error::other("unexpected descriptor"))?;
    let print = serde_json::json!({
        "description": "SHA-256 fingerprint from file_read or file_stat; the call fails with CONFLICT if the file has changed since",
        "type": "string",
        "pattern": "^[0-9a-fA-F]{64}$",
    });
    let properties = |schema: &mut Map<String, Value>| -> io::Result<Map<String, Value>> {
        schema
            .get_mut("properties")
            .and_then(Value::as_object_mut)
            .map(std::mem::take)
            .ok_or_else(|| io::Error::other("unexpected descriptor"))
    };
    match name {
        FILE_WRITE => {
            let mut props = properties(schema)?;
            props.insert("expected_fingerprint".to_owned(), print);
            schema.insert("properties".to_owned(), Value::Object(props));
        }
        FILE_REPLACE => {
            let mut props = properties(schema)?;
            props.insert("expected_fingerprint".to_owned(), print);
            let edit = serde_json::json!({
                "type": "object",
                "properties": {
                    "target": props.get("target").cloned().unwrap_or(Value::Null),
                    "replacement": props.get("replacement").cloned().unwrap_or(Value::Null),
                    "allow_multiple": props.get("allow_multiple").cloned().unwrap_or(Value::Null),
                },
                "required": ["target", "replacement"],
            });
            props.insert(
                "edits".to_owned(),
                serde_json::json!({
                    "description": "Instead of target and replacement: up to 128 edits applied in order, all of them or none; the file is written once",
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 128,
                    "items": edit,
                }),
            );
            schema.insert("properties".to_owned(), Value::Object(props));
            schema.insert("required".to_owned(), serde_json::json!(["path"]));
        }
        _ => {}
    }
    Ok(())
}

/// SPEC-016 FR-2: `file_copy`, described like `file_move`, whose arguments it takes.
fn copy_descriptor(moving: &Value) -> Value {
    let mut copy = moving.clone();
    copy["name"] = FILE_COPY.into();
    copy["title"] = "Copy a file".into();
    copy["description"] =
        "Copy one regular file. The source is not changed; an existing destination is kept unless overwrite is true.".into();
    copy["inputSchema"]["properties"]["overwrite"]["description"] =
        "Whether to replace an existing destination file".into();
    copy["annotations"]["destructiveHint"] = false.into();
    copy
}

/// SPEC-016 FR-5: the edits of `file_replace`, checked as its schema says.
fn edits(arguments: Option<&Map<String, Value>>) -> Result<Vec<(String, String, bool)>, String> {
    let refuse = |why: &str| {
        Err(format!(
            "MCP error -32602: Input validation error: Invalid arguments for tool {FILE_REPLACE}: {why}"
        ))
    };
    let fields = arguments.cloned().unwrap_or_default();
    if fields.contains_key("target") || fields.contains_key("replacement") {
        return refuse("edits cannot be combined with target or replacement");
    }
    let Some(list) = fields.get("edits").and_then(Value::as_array) else {
        return refuse("Invalid input: expected array at edits");
    };
    if list.is_empty() || list.len() > 128 {
        return refuse("edits must have 1 to 128 items");
    }
    let mut out = Vec::with_capacity(list.len());
    for (at, edit) in list.iter().enumerate() {
        let find = edit.get("target").and_then(Value::as_str).unwrap_or("");
        let with = edit.get("replacement").and_then(Value::as_str);
        let every = edit.get("allow_multiple");
        if find.is_empty() {
            return refuse(&format!(
                "Too small: expected string to have >=1 characters at edits.{at}.target"
            ));
        }
        let Some(with) = with else {
            return refuse(&format!(
                "Invalid input: expected string at edits.{at}.replacement"
            ));
        };
        let every = match every {
            None | Some(Value::Null) => false,
            Some(Value::Bool(every)) => *every,
            Some(_) => {
                return refuse(&format!(
                    "Invalid input: expected boolean at edits.{at}.allow_multiple"
                ));
            }
        };
        out.push((find.to_owned(), with.to_owned(), every));
    }
    Ok(out)
}

/// SPEC-013, second slice: the parsed commands on the card, at most this many characters.
const COMMANDS_MOST: usize = 2000;

fn held(scope: &Mutex<String>) -> MutexGuard<'_, String> {
    scope.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One call from its arguments to the text of the answer: `Ok` is a result, `Err` an error result.
fn answer(
    files: &Files,
    scope: &Mutex<String>,
    shared: &Mutex<String>,
    tool: &str,
    arguments: Option<&Map<String, Value>>,
    approved: Option<&str>,
) -> Result<String, String> {
    let mut input = Input::new(tool, arguments);
    let root = || Json::Str(files.workspace().root().to_owned());
    let here = || held(scope).clone();
    let outcome = match tool {
        FILE_STAT => {
            let path = input.text("path");
            input.accept()?;
            files.stat(path, &here())
        }
        FILE_LIST => {
            let path = input.text("path");
            let recursive = input.flag("recursive");
            let most = input.whole("max_entries", true, Some(10_000));
            let offset = input.whole("offset", false, None);
            input.accept()?;
            files.list(
                path,
                &here(),
                recursive,
                most.unwrap_or(500),
                offset.unwrap_or(0),
            )
        }
        FILE_READ => {
            let path = input.text("path");
            let base64 = input.choice("encoding", &["utf8", "base64"]) == 1;
            let offset = input.whole("offset", false, None);
            let length = input.whole("length", true, Some(files.max_bytes()));
            input.accept()?;
            files.read(path, &here(), base64, offset.unwrap_or(0), length)
        }
        FILE_SEARCH => {
            let path = input.text("path");
            let pattern = input.maybe("pattern");
            let query = input.maybe("query");
            let exact = input.flag("case_sensitive");
            let most = input.whole("max_results", true, Some(1000));
            input.accept()?;
            files.search(path, &here(), pattern, query, exact, most.unwrap_or(100))
        }
        SET_CWD => {
            let path = input.text("path");
            input.accept()?;
            // Held from the lookup to the change: two callers of one scope cannot interleave.
            let mut place = held(scope);
            files.set_cwd(path, &place).map(|dir| {
                *place = dir.clone();
                let message = format!("Active working directory switched to: {dir}");
                Json::Map(vec![
                    ("cwd", Json::Str(dir)),
                    ("files_root", root()),
                    ("message", Json::Str(message)),
                ])
            })
        }
        FILE_WRITE => {
            let path = input.text("path");
            let data = input.any("data");
            let base64 = input.choice("encoding", &["utf8", "base64"]) == 1;
            let append = input.flag("append");
            let expected = files
                .v2()
                .then(|| input.maybe("expected_fingerprint"))
                .flatten();
            input.accept()?;
            files.write(path, &here(), data, base64, append, expected.or(approved))
        }
        FILE_REPLACE if files.v2() && arguments.is_some_and(|a| a.contains_key("edits")) => {
            let path = input.text("path");
            let expected = input.maybe("expected_fingerprint");
            input.accept()?;
            let edits = edits(arguments)?;
            files.replace_many(path, &here(), &edits, expected.or(approved))
        }
        FILE_COPY => {
            let source = input.text("source");
            let destination = input.text("destination");
            let overwrite = input.flag("overwrite");
            input.accept()?;
            files.copy(source, destination, &here(), overwrite)
        }
        FILE_REPLACE => {
            let path = input.text("path");
            let find = input.text("target");
            let with = input.any("replacement");
            let every = input.flag("allow_multiple");
            let expected = files
                .v2()
                .then(|| input.maybe("expected_fingerprint"))
                .flatten();
            input.accept()?;
            files.replace(path, &here(), find, with, every, expected.or(approved))
        }
        FILE_MKDIR => {
            let path = input.text("path");
            input.accept()?;
            files.mkdir(path, &here())
        }
        FILE_MOVE => {
            let source = input.text("source");
            let destination = input.text("destination");
            let overwrite = input.flag("overwrite");
            input.accept()?;
            files.rename(source, destination, &here(), overwrite)
        }
        FILE_DELETE => {
            let path = input.text("path");
            let recursive = input.flag("recursive");
            input.accept()?;
            files
                .delete(path, &here(), recursive)
                .map(|(answer, gone)| {
                    // A working directory in the tree that went is the root again: the one of this
                    // caller and the shared one.
                    for scope in [scope, shared] {
                        let mut place = held(scope);
                        if files.within(&gone, &place) {
                            *place = files.workspace().root().to_owned();
                        }
                    }
                    answer
                })
        }
        // workspace_get_cwd
        _ => {
            input.accept()?;
            Ok(Json::Map(vec![
                ("cwd", Json::Str(here())),
                ("files_root", root()),
            ]))
        }
    };
    // Results are not logs: whole configured credential values are replaced, nothing else is rewritten.
    let mask = |text: &str| files.workspace().mask(text);
    match outcome {
        Ok(value) => Ok(value.pretty(&mask)),
        Err(message) => {
            Err(Json::Map(vec![("error", Json::Str(message.to_string()))]).pretty(&mask))
        }
    }
}

impl ServerHandler for NativeTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
    }
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        // Every revision this SDK negotiates. A client that asks for an older one keeps it, as with
        // the TS SDK, instead of being answered in a revision it may not know.
        const SUPPORTED: &[ProtocolVersion] = &[
            ProtocolVersion::V_2024_11_05,
            ProtocolVersion::V_2025_03_26,
            ProtocolVersion::V_2025_06_18,
            ProtocolVersion::V_2025_11_25,
            ProtocolVersion::V_2026_07_28,
        ];
        Cow::Borrowed(SUPPORTED)
    }
    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.catalog.iter().find(|tool| tool.name == name).cloned()
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.catalog.to_vec()))
    }
    /// A cancel of a call in progress (`notifications/cancelled`): it comes in a request of its own.
    async fn on_cancelled(
        &self,
        params: rmcp::model::CancelledNotificationParam,
        context: rmcp::service::NotificationContext<RoleServer>,
    ) {
        let Some(id) = params.request_id else {
            return;
        };
        let who = context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<crate::access::Principal>())
            .cloned()
            .or_else(|| self.principal.clone());
        let found = lock_calls(&self.calls)
            .get(&call_key(who.as_ref(), &id))
            .cloned();
        if let Some(call) = found {
            call.cancel();
        }
    }

    async fn call_tool(
        &self,
        args: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // SPEC-021-rooms-2 FR-17: a member of a room works in the folder the room gave it, if it did,
        // and what it changes is recorded in the history under a label of its own.
        if let Some(rooms) = &self.rooms
            && let Some(who) = self.who(&context).filter(|who| !who.legacy)
        {
            let scope = rooms.member_scope(&who.id);
            if scope.is_some() || rooms.is_member(&who.id) {
                let label: Arc<str> = format!("{}:member:{}", self.session, who.id).into();
                return self.in_member(scope, label).run_tool(args, context).await;
            }
        }
        self.run_tool(args, context).await
    }
}

impl NativeTools {
    /// The same tools for a member of a room: `scope`, when the room gave it a folder, is the working
    /// directory of every call, and `session` is the label its changes carry in the history.
    fn in_member(&self, scope: Option<Arc<Mutex<String>>>, session: Arc<str>) -> Self {
        Self {
            files: self.files.clone(),
            catalog: self.catalog.clone(),
            scope: scope.clone().unwrap_or_else(|| self.scope.clone()),
            shared: scope.unwrap_or_else(|| self.shared.clone()),
            session,
            access: self.access.clone(),
            principal: self.principal.clone(),
            rooms: self.rooms.clone(),
            providers: self.providers.clone(),
            workers: self.workers.clone(),
            jobs: self.jobs.clone(),
            limits: self.limits,
            approvals: self.approvals.clone(),
            calls: self.calls.clone(),
        }
    }
    /// SPEC-022 FR-17: in the setting With a confirmation each request of the advisor has a card with
    /// the text that leaves the machine; no answer is a no.
    async fn advisor_card(
        &self,
        rooms: &crate::rooms::Rooms,
        who: &crate::access::Principal,
        args: Option<&serde_json::Map<String, serde_json::Value>>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(), String> {
        if !rooms.advisor_confirms() || rooms.advisor_room(who).is_err() {
            return Ok(());
        }
        let get = |key: &str| {
            args.and_then(|a| a.get(key))
                .and_then(serde_json::Value::as_str)
        };
        let text = get("text").unwrap_or_default();
        let summary: String = self
            .files
            .workspace()
            .mask(text)
            .chars()
            .take(300)
            .collect();
        let extra = serde_json::json!({
            "reason": format!(
                "advisor ({}): {} characters go to a provider",
                get("kind").unwrap_or("any kind"),
                text.chars().count()
            )
        });
        self.approvals
            .ask_always(
                &self.files,
                crate::consult::TOOL,
                crate::approval::Risk::Low,
                summary,
                extra,
                cancel,
            )
            .await
            .map_err(|text| format!("DENIED: the owner did not allow this request: {text}"))
    }
    async fn run_tool(
        &self,
        args: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // A cancel names the request; the server keeps no sessions, so it is found here.
        let key = call_key(self.who(&context).as_ref(), &context.id);
        lock_calls(&self.calls).insert(key.clone(), context.ct.clone());
        let _registered = Registered {
            calls: self.calls.clone(),
            key,
        };
        // SPEC-022 FR-2: the list of providers touches no file or command and shows no key.
        if let Some(providers) = &self.providers
            && args.name == crate::providers::TOOL
        {
            return Ok(
                CallToolResult::success(vec![ContentBlock::text(providers.for_agents())]).into(),
            );
        }
        // SPEC-022 FR-4: the advisor; the room checks that the caller is a coordinator who may ask.
        if let (Some(providers), Some(rooms)) = (&self.providers, &self.rooms)
            && args.name == crate::consult::TOOL
        {
            let outcome = match self.who(&context) {
                Some(who) => {
                    match self
                        .advisor_card(rooms, &who, args.arguments.as_ref(), &context.ct)
                        .await
                    {
                        Err(refusal) => Err(refusal),
                        Ok(()) => {
                            crate::consult::tool(providers, rooms, &who, args.arguments.as_ref())
                                .await
                        }
                    }
                }
                None => Err("DENIED: Only the coordinator of a room asks the advisor".to_owned()),
            };
            let block = |text: String| vec![ContentBlock::text(text)];
            return Ok(match outcome {
                Ok(text) => CallToolResult::success(block(text)),
                Err(text) => CallToolResult::error(block(text)),
            }
            .into());
        }
        // SPEC-022 FR-5: a coordinator proposes the grant of a worker; only the owner gives it.
        if let (Some(providers), Some(rooms)) = (&self.providers, &self.rooms)
            && args.name == crate::grant::TOOL
        {
            let outcome = match self.who(&context) {
                Some(who) => {
                    crate::grant::tool(&self.files, providers, rooms, &who, args.arguments.as_ref())
                }
                None => Err("DENIED: Only the coordinator of a room proposes a grant".to_owned()),
            };
            let block = |text: String| vec![ContentBlock::text(text)];
            return Ok(match outcome {
                Ok(text) => CallToolResult::success(block(text)),
                Err(text) => CallToolResult::error(block(text)),
            }
            .into());
        }
        // SPEC-022 FR-6: a coordinator starts, asks after and stops its workers.
        if let (Some(workers), Some(rooms)) = (&self.workers, &self.rooms)
            && args.name == crate::workers::TOOL
        {
            let outcome = match self.who(&context) {
                Some(who) => {
                    crate::workers::tool(workers, rooms, &who, args.arguments.as_ref()).await
                }
                None => Err("DENIED: Only the coordinator of a room runs workers".to_owned()),
            };
            let block = |text: String| vec![ContentBlock::text(text)];
            return Ok(match outcome {
                Ok(text) => CallToolResult::success(block(text)),
                Err(text) => CallToolResult::error(block(text)),
            }
            .into());
        }
        // SPEC-021: the room tools touch no file, command or network: no approval card; the room
        // checks the token itself (FR-2).
        if let Some(rooms) = &self.rooms
            && let Some(name) = crate::rooms::TOOLS
                .iter()
                .copied()
                .find(|t| *t == args.name)
        {
            let who = self.who(&context);
            // FR-8: the paths of a task are resolved as a write by the file layer resolves them.
            let paths = if name == "room_assign" {
                args.arguments
                    .as_ref()
                    .and_then(|a| a.get("paths"))
                    .and_then(Value::as_array)
                    .map(|list| {
                        let cwd = held(&self.scope).clone();
                        list.iter()
                            .map(|p| match p.as_str() {
                                Some(p) => self.files.browser_target(p, &cwd, FILE_WRITE),
                                None => Err("INVALID: a path is text".to_owned()),
                            })
                            .collect::<Result<Vec<String>, String>>()
                    })
            } else {
                None
            };
            // FR-17: the folder of the member, as a command would start in it.
            let folder = if name == "room_assign" {
                args.arguments
                    .as_ref()
                    .and_then(|a| a.get("folder"))
                    .map(|folder| match folder.as_str() {
                        Some(folder) => {
                            let here = held(&self.scope).clone();
                            self.files.terminal_cwd(folder, &here).and_then(|resolved| {
                                if crate::grant::forbidden(&resolved) {
                                    Err("FOLDER_DENIED: a folder of the system, of the user or of the server".to_owned())
                                } else {
                                    Ok(resolved)
                                }
                            })
                        }
                        None => Err("INVALID: a folder is text".to_owned()),
                    })
            } else {
                None
            };
            let resolved = crate::rooms::Resolved { paths, folder };
            let outcome = rooms
                .call(
                    who.as_ref(),
                    name,
                    args.arguments.as_ref(),
                    &context.ct,
                    resolved,
                )
                .await;
            let block = |text: String| vec![ContentBlock::text(text)];
            return Ok(match outcome {
                Ok(text) => CallToolResult::success(block(text)),
                Err(text) => CallToolResult::error(block(text)),
            }
            .into());
        }
        if self.jobs.is_some()
            && let Some(name) = crate::jobs::TOOLS
                .iter()
                .copied()
                .chain([crate::files::READ_IMAGE])
                .find(|t| *t == args.name && self.files.workspace().enabled(t))
        {
            return Ok(self
                .extra(name, args.arguments.as_ref(), &context)
                .await
                .into());
        }
        if let Some(name) = crate::browser::TOOLS
            .iter()
            .copied()
            .find(|t| *t == args.name && self.files.workspace().enabled(t))
        {
            if let Err(text) = self.admit(name, args.arguments.as_ref(), &context).await {
                return Ok(CallToolResult::error(vec![ContentBlock::text(text)]).into());
            }
            let cwd = held(&self.scope).clone();
            let owner = self.member_owner(&context);
            let outcome = crate::browser::call(
                &self.files,
                name,
                args.arguments.as_ref(),
                self.limits.output,
                &cwd,
                owner.as_deref(),
            )
            .await;
            let block = |text: String| vec![ContentBlock::text(text)];
            return Ok(match outcome {
                Ok(text) => CallToolResult::success(block(text)),
                Err(text) => CallToolResult::error(block(text)),
            }
            .into());
        }
        let copy =
            self.files.v2() && args.name == FILE_COPY && self.files.workspace().enabled(FILE_COPY);
        let tool = if copy {
            Some(FILE_COPY)
        } else {
            self.files.workspace().tool(&args.name)
        }
        .ok_or_else(|| ErrorData::invalid_params("Unknown or disabled tool", None))?;
        let block = |text: String| vec![ContentBlock::text(text)];
        // SPEC-013, second slice: the fingerprint the owner saw; the write checks it again.
        let approved = match self.admit(tool, args.arguments.as_ref(), &context).await {
            Ok(approved) => approved,
            Err(text) => return Ok(CallToolResult::error(block(text)).into()),
        };
        if tool == TERMINAL_EXECUTE {
            let outcome = self.terminal(args.arguments.as_ref(), &context.ct).await;
            return Ok(match outcome {
                Ok(text) => CallToolResult::success(block(text)),
                Err(text) => CallToolResult::error(block(text)),
            }
            .into());
        }
        let (files, arguments) = (self.files.clone(), args.arguments);
        let (scope, shared) = (self.scope.clone(), self.shared.clone());
        // Disk work blocks: keep it off the thread that serves every other request.
        let session = self.session.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            crate::files::history::in_session(&session, || {
                answer(
                    &files,
                    &scope,
                    &shared,
                    tool,
                    arguments.as_ref(),
                    approved.as_deref(),
                )
            })
        })
        .await
        .map_err(|_| ErrorData::internal_error("The tool stopped unexpectedly", None))?;
        Ok(match outcome {
            Ok(text) => CallToolResult::success(block(text)),
            Err(text) => CallToolResult::error(block(text)),
        }
        .into())
    }
}

/// The key of a call for its cancel: the token that asked (or none) and the number of the request.
/// Two clients with one token and the same request number in flight at once share a key.
fn call_key(who: Option<&crate::access::Principal>, id: &impl std::fmt::Display) -> String {
    format!(
        "{}|{id}",
        who.map_or("-", |principal| principal.id.as_str())
    )
}

type Calls = Mutex<std::collections::HashMap<String, tokio_util::sync::CancellationToken>>;

/// Every call in progress of this server, by `call_key`.
static CALLS: std::sync::LazyLock<Arc<Calls>> = std::sync::LazyLock::new(Arc::default);

/// The most a cancel notification is read for: it is a few hundred bytes.
const CANCEL_MOST: usize = 64 * 1024;

/// SPEC-011 R4a AC10: rmcp serves `/mcp` without sessions and lets notifications go, so a cancel
/// of a call in progress is read here, before rmcp, and reaches the call by who asked and the number
/// of its request. Anything else, and every larger body, passes as it came.
pub async fn read_cancels(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let small = request.method() == axum::http::Method::POST
        && request
            .headers()
            .get(axum::http::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok())
            .is_some_and(|length| length <= CANCEL_MOST);
    if !small {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, CANCEL_MOST).await else {
        return axum::http::StatusCode::BAD_REQUEST.into_response();
    };
    if let Ok(message) = serde_json::from_slice::<Value>(&bytes) {
        let who = parts.extensions.get::<crate::access::Principal>();
        let all: Vec<&Value> = match &message {
            Value::Array(list) => list.iter().collect(),
            one => vec![one],
        };
        for one in all {
            if one["method"] != "notifications/cancelled" {
                continue;
            }
            let id = match &one["params"]["requestId"] {
                Value::Number(number) => number.to_string(),
                Value::String(text) => text.clone(),
                _ => continue,
            };
            let found = lock_calls(&CALLS).get(&call_key(who, &id)).cloned();
            if let Some(call) = found {
                call.cancel();
            }
        }
    }
    next.run(axum::extract::Request::from_parts(
        parts,
        axum::body::Body::from(bytes),
    ))
    .await
}

fn lock_calls(
    calls: &Calls,
) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, tokio_util::sync::CancellationToken>>
{
    calls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Takes a call off the list when it ends, however it ends.
struct Registered {
    calls: Arc<Calls>,
    key: String,
}

impl Drop for Registered {
    fn drop(&mut self) {
        lock_calls(&self.calls).remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcp_terminal_core::Workspace;

    #[test]
    fn clones_share_one_working_directory_and_a_session_keeps_its_own() {
        let root = r"C:\fixture-root";
        let files = Files::new(
            Workspace::new(root, "", &[]),
            root.to_owned(),
            "",
            "",
            "",
            64,
        );
        let shared = NativeTools::new(files).unwrap();
        let other = shared.clone();
        *held(&shared.scope) = r"C:\fixture-root\a".to_owned();
        assert_eq!(*held(&other.scope), r"C:\fixture-root\a");
        // A session starts where the shared directory is at that moment, then the two part ways.
        let session = other.session();
        assert_eq!(*held(&session.scope), r"C:\fixture-root\a");
        *held(&session.scope) = r"C:\fixture-root\b".to_owned();
        assert_eq!(*held(&shared.scope), r"C:\fixture-root\a");
        *held(&shared.scope) = root.to_owned();
        assert_eq!(*held(&session.scope), r"C:\fixture-root\b");
        assert_eq!(*held(&other.scope), root);
    }
}
