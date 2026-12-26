//! The browser tools (SPEC-011 R4b): all 12 in Rust on `chromiumoxide`, owner's decision of 09.12.2026.
//!
//! One browser session for the whole process, as the reference's `browserManager`: a browser this
//! server started (`launched`) or one it attached to (`connected`), and the tab the tools work on.
pub mod act;
pub mod launch;
pub mod policy;
pub mod text;

use crate::{
    files::{Files, Noted},
    input::Input,
};
use chromiumoxide::{
    Browser, Page,
    cdp::{
        browser_protocol::browser::BrowserContextId,
        browser_protocol::target::{
            CreateBrowserContextParams, CreateTargetParams, DisposeBrowserContextParams,
            GetTargetsParams, TargetId, TargetInfo,
        },
        js_protocol::runtime::EvaluateParams,
    },
    handler::{HandlerConfig, viewport::Viewport},
};
use futures::{StreamExt, future::join_all};
use mcp_terminal_core::json::Json;
use serde_json::{Map, Value};
use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{sync::Mutex, task::JoinHandle, time::timeout};

pub const OPEN: &str = "browser_open";
pub const CLOSE: &str = "browser_close";
pub const CONNECT: &str = "browser_connect";
pub const LIST_TABS: &str = "browser_list_tabs";
pub const SELECT_TAB: &str = "browser_select_tab";
pub const GET_CONTENT: &str = "browser_get_content";
pub const NAVIGATE: &str = "browser_navigate";
pub const EVALUATE: &str = "browser_evaluate";
pub const CLICK: &str = "browser_click";
pub const TYPE: &str = "browser_type";
pub const SCREENSHOT: &str = "browser_screenshot";
pub const NEW_TAB: &str = "browser_new_tab";
/// The browser tools, in the order TS registers them.
pub const TOOLS: [&str; 12] = [
    OPEN,
    NAVIGATE,
    EVALUATE,
    CLICK,
    TYPE,
    GET_CONTENT,
    SCREENSHOT,
    CONNECT,
    LIST_TABS,
    SELECT_TAB,
    NEW_TAB,
    CLOSE,
];

const DEFAULT_CDP: &str = "http://127.0.0.1:9222";
const NO_SESSION: &str = "No browser session. Call browser_connect to attach to your running browser, or browser_open to launch one.";
const SHORT: Duration = Duration::from_millis(1500);

type Fields = Vec<(&'static str, Json)>;

enum Mode {
    Launched(Box<launch::Launched>),
    Connected,
}

struct Session {
    browser: Browser,
    events: JoinHandle<()>,
    alive: Arc<AtomicBool>,
    mode: Mode,
    endpoint: Option<String>,
    headless: bool,
    active: Option<TargetId>,
    /// Tabs in the order they became known, as the reference's `browser.pages()` lists them.
    order: Vec<TargetId>,
    /// SPEC-021-rooms-2 FR-17: whose view of the browser `active`, `order` and `context` are now:
    /// the token of a member of a room, or empty for everyone else.
    scope: String,
    /// The private context of a member (own cookies, storage and tabs); `None` for the shared view.
    context: Option<BrowserContextId>,
    /// The views that are not the current one.
    parked: HashMap<String, Scope>,
}

/// What a member of a room has in the shared browser while another view is the current one.
#[derive(Default)]
struct Scope {
    context: Option<BrowserContextId>,
    active: Option<TargetId>,
    order: Vec<TargetId>,
}

/// The view the call in hand works in; a session born during the call takes it.
static WANTED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn wanted() -> String {
    WANTED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

struct Tab {
    id: TargetId,
    url: String,
}

static SESSION: LazyLock<Mutex<Option<Session>>> = LazyLock::new(|| Mutex::new(None));

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn env(name: &str) -> Option<String> {
    crate::settings::var(name).filter(|v| !v.is_empty())
}

async fn attach_to(
    address: &str,
    viewport: Option<Viewport>,
) -> Result<(Browser, JoinHandle<()>, Arc<AtomicBool>), String> {
    let config = HandlerConfig {
        viewport,
        ignore_https_errors: false,
        ..HandlerConfig::default()
    };
    let (mut browser, mut handler) = Browser::connect_with_config(address, config)
        .await
        .map_err(err)?;
    let alive = Arc::new(AtomicBool::new(true));
    let flag = alive.clone();
    let events = tokio::spawn(async move {
        while handler.next().await.is_some() {}
        flag.store(false, Ordering::SeqCst);
    });
    let _ = browser.fetch_targets().await;
    Ok((browser, events, alive))
}

async fn evaluate(page: &Page, expression: &str) -> Result<Value, String> {
    let params = EvaluateParams::builder()
        .expression(expression)
        .return_by_value(true)
        .await_promise(true)
        .build()
        .map_err(err)?;
    let result = page.evaluate_expression(params).await.map_err(err)?;
    Ok(result.value().cloned().unwrap_or(Value::Null))
}

async fn title(page: &Page) -> String {
    match timeout(SHORT, evaluate(page, "document.title")).await {
        Ok(Ok(Value::String(title))) => title,
        _ => String::new(),
    }
}

/// `pageState`: whether the tab is shown and has the focus, false for both when it does not answer.
async fn state(page: &Page) -> (bool, bool) {
    let asked = evaluate(
        page,
        "({ visible: document.visibilityState === 'visible', focused: document.hasFocus() })",
    );
    match timeout(SHORT, asked).await {
        Ok(Ok(v)) => (
            v.get("visible").and_then(Value::as_bool).unwrap_or(false),
            v.get("focused").and_then(Value::as_bool).unwrap_or(false),
        ),
        _ => (false, false),
    }
}

impl Session {
    fn live(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
    fn mode_name(&self) -> &'static str {
        match self.mode {
            Mode::Launched(_) => "launched",
            Mode::Connected => "connected",
        }
    }
    /// FR-17: switches to the view of `key` (empty: the shared one); what the current view had is parked.
    fn enter(&mut self, key: &str) {
        if self.scope == key {
            return;
        }
        let leaving = Scope {
            context: self.context.take(),
            active: self.active.take(),
            order: std::mem::take(&mut self.order),
        };
        let before = std::mem::replace(&mut self.scope, key.to_owned());
        self.parked.insert(before, leaving);
        let coming = self.parked.remove(key).unwrap_or_default();
        self.context = coming.context;
        self.active = coming.active;
        self.order = coming.order;
    }
    /// The private context of a member is made when it first needs it.
    async fn context_ready(&mut self) -> Result<(), String> {
        if !self.scope.is_empty() && self.context.is_none() {
            let made = self
                .browser
                .execute(CreateBrowserContextParams::default())
                .await
                .map_err(err)?;
            self.context = Some(made.result.browser_context_id);
        }
        Ok(())
    }
    /// Whether a tab belongs to the current view: a member sees the tabs of its own context, everyone
    /// else the tabs that are in no member's context.
    fn owns(&self, info: &TargetInfo) -> bool {
        if self.scope.is_empty() {
            !self
                .parked
                .values()
                .any(|s| s.context.is_some() && s.context == info.browser_context_id)
        } else {
            self.context.is_some() && self.context == info.browser_context_id
        }
    }
    async fn tabs(&mut self) -> Result<Vec<Tab>, String> {
        self.context_ready().await?;
        let infos = self
            .browser
            .execute(GetTargetsParams::default())
            .await
            .map_err(err)?
            .result
            .target_infos;
        let pages: Vec<_> = infos
            .into_iter()
            .filter(|t| t.r#type == "page" && self.owns(t))
            .collect();
        self.order
            .retain(|id| pages.iter().any(|p| &p.target_id == id));
        for page in &pages {
            if !self.order.contains(&page.target_id) {
                self.order.push(page.target_id.clone());
            }
        }
        Ok(self
            .order
            .iter()
            .filter_map(|id| pages.iter().find(|p| &p.target_id == id))
            .map(|p| Tab {
                id: p.target_id.clone(),
                url: p.url.clone(),
            })
            .collect())
    }
    async fn page(&self, id: &TargetId) -> Result<Page, String> {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            match self.browser.get_page(id.clone()).await {
                Ok(page) => return Ok(page),
                Err(e) if Instant::now() >= until => return Err(err(e)),
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
    async fn new_page(&mut self) -> Result<TargetId, String> {
        self.context_ready().await?;
        let page = match &self.context {
            Some(context) => {
                let target = CreateTargetParams::builder()
                    .url("about:blank")
                    .browser_context_id(context.clone())
                    .build()
                    .map_err(err)?;
                self.browser.new_page(target).await
            }
            None => self.browser.new_page("about:blank").await,
        }
        .map_err(err)?;
        let id = page.target_id().clone();
        if !self.order.contains(&id) {
            self.order.push(id.clone());
        }
        Ok(id)
    }
    /// `findVisiblePage`: the focused shown tab, else any shown tab.
    async fn visible(&self, tabs: &[Tab]) -> Option<TargetId> {
        let states = join_all(tabs.iter().map(|tab| async move {
            match self.page(&tab.id).await {
                Ok(page) => state(&page).await,
                Err(_) => (false, false),
            }
        }))
        .await;
        let at = states
            .iter()
            .position(|(v, f)| *v && *f)
            .or_else(|| states.iter().position(|(v, _)| *v))?;
        Some(tabs[at].id.clone())
    }
    /// `listTabs` rows: index, url, title, active, visible.
    async fn rows(&mut self) -> Result<Vec<Json>, String> {
        let tabs = self.tabs().await?;
        let active = self.active.clone();
        let this = &*self;
        let rows = join_all(tabs.iter().enumerate().map(|(index, tab)| {
            let active = active.as_ref() == Some(&tab.id);
            async move {
                let (title, visible) = match this.page(&tab.id).await {
                    Ok(page) => {
                        let (title, (visible, _)) = tokio::join!(title(&page), state(&page));
                        (title, visible)
                    }
                    Err(_) => (String::new(), false),
                };
                Json::Map(vec![
                    ("index", Json::Num(index as u64)),
                    ("url", Json::Str(tab.url.clone())),
                    ("title", Json::Str(title)),
                    ("active", Json::Bool(active)),
                    ("visible", Json::Bool(visible)),
                ])
            }
        }))
        .await;
        Ok(rows)
    }
}

/// FR-17: the seat of `owner` ended, or it closed its browser: its private context is disposed with its
/// tabs, the tabs of the others and the browser stay.
async fn drop_scope(session: &mut Session, owner: &str) {
    session.enter("");
    if let Some(scope) = session.parked.remove(owner)
        && let Some(id) = scope.context
    {
        let _ = timeout(
            Duration::from_secs(5),
            session
                .browser
                .execute(DisposeBrowserContextParams::new(id)),
        )
        .await;
    }
}

/// FR-17: the seat of `owner` ended (revoked, or its room closed, erased or expired).
pub async fn release(owner: &str) {
    let mut slot = SESSION.lock().await;
    if let Some(session) = slot.as_mut() {
        drop_scope(session, owner).await;
    }
}

/// ``close``: a launched browser is closed, an attached one only let go.
/// `close` of the reference. `files` is where it leaves its audit record; a browser that is already gone
/// leaves none, as there.
async fn close(slot: &mut Option<Session>, files: Option<&Files>) -> Fields {
    if let Some(mut session) = slot.take() {
        let live = session.live();
        match session.mode {
            Mode::Connected if live => {
                session.events.abort();
                if let Some(files) = files {
                    let endpoint = session.endpoint.clone().unwrap_or_default();
                    files.audit(
                        "BROWSER_DISCONNECT",
                        &[("endpoint", Noted::Text(&endpoint))],
                    );
                }
                return vec![
                    ("closed", Json::Bool(false)),
                    ("disconnected", Json::Bool(true)),
                    (
                        "message",
                        Json::Str(
                            "Disconnected from your browser. It keeps running with all tabs open."
                                .to_owned(),
                        ),
                    ),
                ];
            }
            Mode::Connected => session.events.abort(),
            Mode::Launched(launched) => {
                let _ = timeout(Duration::from_secs(5), session.browser.close()).await;
                session.events.abort();
                (*launched).end().await;
                if let (Some(files), true) = (files, live) {
                    files.audit("BROWSER_CLOSE", &[]);
                }
            }
        }
    }
    vec![
        ("closed", Json::Bool(true)),
        (
            "message",
            Json::Str("Browser closed successfully".to_owned()),
        ),
    ]
}

async fn cdp_available(endpoint: &str) -> bool {
    if endpoint.starts_with("ws") {
        return true;
    }
    let client = reqwest::Client::new();
    let asked = client.get(format!("{endpoint}/json/version")).send();
    matches!(timeout(SHORT, asked).await, Ok(Ok(r)) if r.status().is_success())
}

/// `attachToCdp`: let go of any session, start a debugging browser when asked, then attach.
async fn attach(
    slot: &mut Option<Session>,
    files: &Files,
    endpoint: &str,
    launch_if_missing: bool,
    edge_first: bool,
    timeout_ms: u64,
) -> Result<bool, String> {
    if slot.is_some() {
        close(slot, Some(files)).await;
    }
    let mut launched = false;
    if !cdp_available(endpoint).await {
        if !launch_if_missing {
            return Err(format!(
                "No browser with remote debugging found at {endpoint}. Start Chrome with --remote-debugging-port=9222 --user-data-dir=<profile dir> (Chrome 136+ ignores the debugging port for the default profile), or call browser_connect with launch_if_missing=true."
            ));
        }
        let url = url::Url::parse(endpoint).map_err(err)?;
        let host = url.host_str().unwrap_or("").to_lowercase();
        if !["127.0.0.1", "localhost", "[::1]", "::1"].contains(&host.as_str()) {
            return Err(
                "launch_if_missing works only with a local endpoint (127.0.0.1 / localhost)."
                    .to_owned(),
            );
        }
        let port = url
            .port()
            .map(|p| p.to_string())
            .unwrap_or_else(|| "9222".to_owned());
        let executable = launch::executable(edge_first)?;
        let profile = launch::launch_debug(&executable, &port)?;
        files.audit(
            "BROWSER_LAUNCH_DEBUG",
            &[
                ("executablePath", Noted::Text(&executable)),
                ("port", Noted::Text(&port)),
                ("profileDir", Noted::Text(&profile)),
            ],
        );
        launched = true;
        let until = Instant::now() + Duration::from_millis(timeout_ms);
        let mut up = false;
        while Instant::now() < until {
            if cdp_available(endpoint).await {
                up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        if !up {
            return Err(format!(
                "Browser was started but {endpoint} did not respond within {timeout_ms} ms. If this profile is already open in a window without remote debugging, close that window and retry."
            ));
        }
    }
    let (browser, events, alive) = attach_to(endpoint, None).await?;
    *slot = Some(Session {
        browser,
        events,
        alive,
        mode: Mode::Connected,
        endpoint: Some(endpoint.to_owned()),
        headless: false,
        active: None,
        order: Vec::new(),
        scope: wanted(),
        context: None,
        parked: HashMap::new(),
    });
    Ok(launched)
}

/// `ensureBrowser`.
async fn ensure_browser(
    slot: &mut Option<Session>,
    files: &Files,
    headless: bool,
    edge_first: bool,
) -> Result<(), String> {
    if slot.as_ref().is_some_and(|s| !s.live()) {
        close(slot, Some(files)).await;
    }
    if let Some(session) = slot.as_ref()
        && matches!(session.mode, Mode::Connected)
    {
        return Ok(());
    }
    if slot.is_none()
        && let Some(url) = env("BROWSER_CDP_URL")
    {
        let endpoint = policy::cdp_endpoint(&url, files.full_access())?;
        attach(slot, files, &endpoint, false, edge_first, 15_000).await?;
        return Ok(());
    }
    if let Some(session) = slot.as_ref() {
        if session.headless == headless {
            return Ok(());
        }
        close(slot, Some(files)).await;
    }
    let executable = launch::executable(edge_first)?;
    let (launched, address) = launch::launch(&executable, headless).await?;
    let viewport = headless.then_some(Viewport {
        width: 1280,
        height: 800,
        device_scale_factor: Some(1.0),
        emulating_mobile: false,
        is_landscape: false,
        has_touch: false,
    });
    let (browser, events, alive) = match attach_to(&address, viewport).await {
        Ok(attached) => attached,
        Err(e) => {
            launched.end().await;
            return Err(e);
        }
    };
    *slot = Some(Session {
        browser,
        events,
        alive,
        mode: Mode::Launched(Box::new(launched)),
        endpoint: None,
        headless,
        active: None,
        order: Vec::new(),
        scope: wanted(),
        context: None,
        parked: HashMap::new(),
    });
    Ok(())
}

/// `ensurePage`: the active tab, or the one to start with.
async fn ensure_page(
    slot: &mut Option<Session>,
    files: &Files,
    headless: Option<bool>,
    edge_first: bool,
) -> Result<Page, String> {
    let headless = headless.unwrap_or_else(|| slot.as_ref().is_some_and(|s| s.headless));
    ensure_browser(slot, files, headless, edge_first).await?;
    let session = slot.as_mut().ok_or(NO_SESSION)?;
    let tabs = session.tabs().await?;
    if let Some(id) = session.active.clone()
        && tabs.iter().any(|t| t.id == id)
    {
        return session.page(&id).await;
    }
    let visible = match session.mode {
        Mode::Connected => session.visible(&tabs).await,
        Mode::Launched(_) => None,
    };
    let id = match visible.or_else(|| tabs.first().map(|t| t.id.clone())) {
        Some(id) => id,
        None => session.new_page().await?,
    };
    session.active = Some(id.clone());
    session.page(&id).await
}

/// `requireBrowser`.
async fn require_browser<'a>(
    slot: &'a mut Option<Session>,
    files: &Files,
) -> Result<&'a mut Session, String> {
    if slot.as_ref().is_some_and(|s| !s.live()) {
        close(slot, Some(files)).await;
    }
    if slot.is_none() {
        if env("BROWSER_CDP_URL").is_none() {
            return Err(NO_SESSION.to_owned());
        }
        ensure_browser(slot, files, false, false).await?;
    }
    slot.as_mut().ok_or_else(|| NO_SESSION.to_owned())
}

async fn open(
    slot: &mut Option<Session>,
    files: &Files,
    url: &str,
    headless: bool,
    edge_first: bool,
) -> Result<Fields, String> {
    let full = policy::browser_url(url, files, OPEN)?;
    ensure_browser(slot, files, headless, edge_first).await?;
    let page = match slot.as_ref().map(|s| matches!(s.mode, Mode::Connected)) {
        Some(true) => {
            let session = slot.as_mut().ok_or(NO_SESSION)?;
            let id = session.new_page().await?;
            session.active = Some(id.clone());
            session.page(&id).await?
        }
        _ => ensure_page(slot, files, Some(headless), edge_first).await?,
    };
    let status = act::navigate(&page, &full, act::Wait::DomContentLoaded, 30_000)
        .await?
        .unwrap_or(200);
    let title = title(&page).await;
    let current = act::location(&page).await;
    files.audit(
        "BROWSER_OPEN",
        &[
            ("url", Noted::Text(&full)),
            ("headless", Noted::Flag(headless)),
            ("title", Noted::Text(&title)),
        ],
    );
    Ok(vec![
        ("url", Json::Str(current.clone())),
        ("title", Json::Str(title)),
        ("status", Json::Num(status)),
        ("headless", Json::Bool(headless)),
        (
            "message",
            Json::Str(format!("Browser opened and navigated to {current}")),
        ),
    ])
}

async fn connect(
    slot: &mut Option<Session>,
    files: &Files,
    endpoint: Option<&str>,
    launch_if_missing: bool,
    edge_first: bool,
    timeout_ms: u64,
) -> Result<Fields, String> {
    let named = endpoint
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
        .or_else(|| env("BROWSER_CDP_URL"))
        .unwrap_or_else(|| DEFAULT_CDP.to_owned());
    let endpoint = policy::cdp_endpoint(&named, files.full_access())?;
    let launched = attach(
        slot,
        files,
        &endpoint,
        launch_if_missing,
        edge_first,
        timeout_ms,
    )
    .await?;
    let session = slot.as_mut().ok_or(NO_SESSION)?;
    let version = session.browser.version().await.map_err(err)?.product;
    let tabs = session.tabs().await?;
    if let Some(id) = session.visible(&tabs).await {
        session.active = Some(id);
    }
    let rows = session.rows().await?;
    let active = rows
        .iter()
        .find(|row| matches!(row, Json::Map(f) if f.iter().any(|(k, v)| *k == "active" && matches!(v, Json::Bool(true)))))
        .cloned()
        .unwrap_or(Json::Null);
    let message = if launched {
        "Started a browser with remote debugging and connected to it. Log in to sites in this window once; the profile is persistent."
    } else {
        "Connected to the running browser. Use browser_select_tab to choose which tab other browser_* tools work with."
    };
    Ok(vec![
        ("connected", Json::Bool(true)),
        ("endpoint", Json::Str(endpoint)),
        ("launched", Json::Bool(launched)),
        ("version", Json::Str(version)),
        ("active_tab", active),
        ("tabs", Json::List(rows)),
        ("message", Json::Str(message.to_owned())),
    ])
}

async fn list_tabs(slot: &mut Option<Session>, files: &Files) -> Result<Fields, String> {
    let session = require_browser(slot, files).await?;
    let rows = session.rows().await?;
    Ok(vec![
        ("mode", Json::Str(session.mode_name().to_owned())),
        (
            "endpoint",
            session
                .endpoint
                .clone()
                .map(Json::Str)
                .unwrap_or(Json::Null),
        ),
        ("count", Json::Num(rows.len() as u64)),
        ("tabs", Json::List(rows)),
    ])
}

async fn select_tab(
    slot: &mut Option<Session>,
    files: &Files,
    index: Option<u64>,
    url_contains: Option<&str>,
    title_contains: Option<&str>,
    bring_to_front: bool,
) -> Result<Fields, String> {
    let session = require_browser(slot, files).await?;
    let tabs = session.tabs().await?;
    let url_needle = url_contains
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let title_needle = title_contains
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let mut chosen: Option<usize> = None;
    if let Some(index) = index {
        chosen = usize::try_from(index).ok().filter(|i| *i < tabs.len());
    } else if url_needle.is_some() || title_needle.is_some() {
        for (at, tab) in tabs.iter().enumerate() {
            if let Some(needle) = &url_needle
                && !tab.url.to_lowercase().contains(needle.as_str())
            {
                continue;
            }
            if let Some(needle) = &title_needle {
                let page = session.page(&tab.id).await.ok();
                let named = match &page {
                    Some(page) => title(page).await,
                    None => String::new(),
                };
                if !named.to_lowercase().contains(needle.as_str()) {
                    continue;
                }
            }
            chosen = Some(at);
            break;
        }
    } else if let Some(id) = session.visible(&tabs).await {
        chosen = tabs.iter().position(|t| t.id == id);
    }
    let at = chosen.ok_or("Tab not found. Call browser_list_tabs to see available tabs.")?;
    let tab = &tabs[at];
    session.active = Some(tab.id.clone());
    let page = session.page(&tab.id).await?;
    if bring_to_front {
        page.bring_to_front().await.map_err(err)?;
    }
    let named = title(&page).await;
    let shown = if named.is_empty() {
        tab.url.clone()
    } else {
        named.clone()
    };
    Ok(vec![
        ("index", Json::Num(at as u64)),
        ("url", Json::Str(tab.url.clone())),
        ("title", Json::Str(named)),
        ("message", Json::Str(format!("Active tab: {shown}"))),
    ])
}

/// `waitForSelector` with its 5 s: the element is there, or the wait fails.
async fn wait_for(page: &Page, selector: &str) -> Result<(), String> {
    let quoted = serde_json::to_string(selector).map_err(err)?;
    let probe = format!("document.querySelector({quoted}) !== null");
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if evaluate(page, &probe).await? == Value::Bool(true) {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err(format!("Waiting for selector `{selector}` failed"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn get_content(
    slot: &mut Option<Session>,
    files: &Files,
    kind: usize,
    selector: Option<&str>,
    offset: u64,
    length: Option<u64>,
    max_bytes: u64,
) -> Result<Fields, String> {
    let page = ensure_page(slot, files, None, false).await?;
    let selector = selector.filter(|s| !s.is_empty());
    let as_text = |v: Value| match v {
        Value::String(s) => s,
        _ => String::new(),
    };
    let content = match (kind, selector) {
        (2, _) => title(&page).await,
        (1, None) => page.content().await.map_err(err)?,
        (1, Some(sel)) => {
            wait_for(&page, sel).await?;
            let quoted = serde_json::to_string(sel).map_err(err)?;
            as_text(
                evaluate(
                    &page,
                    &format!("document.querySelector({quoted}).outerHTML"),
                )
                .await?,
            )
        }
        (_, Some(sel)) => {
            wait_for(&page, sel).await?;
            let quoted = serde_json::to_string(sel).map_err(err)?;
            let expression = format!(
                "(el => el.innerText || el.textContent || '')(document.querySelector({quoted}))"
            );
            as_text(evaluate(&page, &expression).await?)
        }
        (_, None) => {
            as_text(evaluate(&page, "document.body ? document.body.innerText : ''").await?)
        }
    };
    let kinds = ["text", "html", "title"];
    let shown = selector
        .map(str::to_owned)
        .unwrap_or_else(|| (if kind == 1 { "html" } else { "body" }).to_owned());
    let mut fields = vec![
        ("type", Json::Str(kinds[kind].to_owned())),
        ("selector", Json::Str(shown)),
    ];
    fields.extend(text::page_text(&content, offset, length, max_bytes));
    Ok(fields)
}

fn field<'a>(fields: &'a Fields, key: &str) -> Option<&'a Json> {
    fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
}
fn text_of<'a>(fields: &'a Fields, key: &str) -> &'a str {
    match field(fields, key) {
        Some(Json::Str(s)) => s,
        _ => "",
    }
}
fn count_of(fields: &Fields, key: &str) -> u64 {
    match field(fields, key) {
        Some(Json::Num(n)) => *n,
        Some(Json::List(items)) => items.len() as u64,
        _ => 0,
    }
}

/// The audit record a tool of the reference leaves after it worked, made from its answer. `selector` is the
/// one given to `browser_get_content`: its answer names `body` where none was.
fn record(files: &Files, tool: &str, fields: &Fields, selector: Option<&str>) {
    let text = |key| Noted::Text(text_of(fields, key));
    let count = |key| Noted::Count(count_of(fields, key));
    let flag = |key| Noted::Flag(matches!(field(fields, key), Some(Json::Bool(true))));
    match tool {
        CLICK => files.audit("BROWSER_CLICK", &[("selector", text("selector"))]),
        TYPE => files.audit(
            "BROWSER_TYPE",
            &[
                ("selector", text("selector")),
                ("textLength", count("textLength")),
            ],
        ),
        GET_CONTENT => {
            let mut details = vec![("type", text("type"))];
            if let Some(selector) = selector {
                details.push(("selector", Noted::Text(selector)));
            }
            details.extend([
                ("offset", count("offset")),
                ("length", count("length")),
                ("truncated", flag("truncated")),
            ]);
            files.audit("BROWSER_GET_CONTENT", &details);
        }
        SCREENSHOT => {
            let mut details = Vec::new();
            if field(fields, "saved_to").is_some() {
                details.push(("savedTo", text("saved_to")));
            }
            details.extend([
                ("fullPage", flag("full_page")),
                ("sizeBytes", count("size_bytes")),
            ]);
            files.audit("BROWSER_SCREENSHOT", &details);
        }
        CONNECT => files.audit(
            "BROWSER_CONNECT",
            &[
                ("endpoint", text("endpoint")),
                ("launched", flag("launched")),
                ("version", text("version")),
                ("tabs", count("tabs")),
            ],
        ),
        SELECT_TAB => files.audit(
            "BROWSER_SELECT_TAB",
            &[("index", count("index")), ("url", text("url"))],
        ),
        NEW_TAB => files.audit("BROWSER_NEW_TAB", &[("url", text("url"))]),
        _ => {}
    }
}

/// Every text inside a value goes through the workspace mask, as the TS result does.
fn masked(value: Value, mask: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(mask(&text)),
        Value::Array(items) => Value::Array(items.into_iter().map(|v| masked(v, mask)).collect()),
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(k, v)| (k, masked(v, mask))).collect())
        }
        other => other,
    }
}

/// One call of a browser tool: `Ok` is the text of a result, `Err` the text of an error result.
pub async fn call(
    files: &Files,
    tool: &str,
    arguments: Option<&Map<String, Value>>,
    max_bytes: u64,
    cwd: &str,
    owner: Option<&str>,
) -> Result<String, String> {
    let mask = |text: &str| files.workspace().mask(text);
    let refuse = |message: String| Json::Map(vec![("error", Json::Str(message))]).pretty(&mask);
    let mut input = Input::new(tool, arguments);
    let mut slot = SESSION.lock().await;
    // FR-17: a member of a room works in its own context of the browser; everyone else in the shared one.
    *WANTED.lock().unwrap_or_else(|e| e.into_inner()) = owner.unwrap_or_default().to_owned();
    if let Some(session) = slot.as_mut() {
        session.enter(owner.unwrap_or_default());
    }
    let mut chosen: Option<String> = None;
    let outcome = match tool {
        OPEN => {
            let url = input.text("url").to_owned();
            let mut headless = input.flag("headless");
            if owner.is_some()
                && let Some(session) = slot.as_ref()
            {
                // A member never restarts the browser the others work in.
                headless = session.headless;
            }
            let edge = input.choice("browser", &["chrome", "edge"]) == 1;
            input.accept()?;
            open(&mut slot, files, &url, headless, edge).await
        }
        CLOSE => {
            input.accept()?;
            if let Some(who) = owner {
                if let Some(session) = slot.as_mut() {
                    drop_scope(session, who).await;
                }
                Ok(vec![
                    ("closed", Json::Bool(true)),
                    (
                        "message",
                        Json::Str(
                            "Your tabs are closed. The browser stays open for the other members."
                                .to_owned(),
                        ),
                    ),
                ])
            } else {
                Ok(close(&mut slot, Some(files)).await)
            }
        }
        CONNECT => {
            let endpoint = input.maybe("endpoint").map(str::to_owned);
            let launch_if_missing = input.flag("launch_if_missing");
            let edge = input.choice("browser", &["chrome", "edge"]) == 1;
            let wait = input.whole("timeout_ms", true, Some(120_000));
            input.accept()?;
            if owner.is_some() && slot.is_some() {
                // The browser is attached already: a member gets the tabs of its own context.
                list_tabs(&mut slot, files).await
            } else {
                connect(
                    &mut slot,
                    files,
                    endpoint.as_deref(),
                    launch_if_missing,
                    edge,
                    wait.unwrap_or(20_000),
                )
                .await
            }
        }
        LIST_TABS => {
            input.accept()?;
            list_tabs(&mut slot, files).await
        }
        SELECT_TAB => {
            let index = input.whole("index", false, Some(9_007_199_254_740_991));
            let url = input.maybe("url_contains").map(str::to_owned);
            let title = input.maybe("title_contains").map(str::to_owned);
            let front = input.flag("bring_to_front");
            input.accept()?;
            select_tab(
                &mut slot,
                files,
                index,
                url.as_deref(),
                title.as_deref(),
                front,
            )
            .await
        }
        GET_CONTENT => {
            let kind = input.choice("type", &["text", "html", "title"]);
            let selector = input.maybe("selector").map(str::to_owned);
            chosen.clone_from(&selector);
            let offset = input.whole("offset", false, Some(9_007_199_254_740_991));
            let length = input.whole("length", true, Some(9_007_199_254_740_991));
            input.accept()?;
            get_content(
                &mut slot,
                files,
                kind,
                selector.as_deref(),
                offset.unwrap_or(0),
                length,
                max_bytes,
            )
            .await
        }
        NAVIGATE => {
            let url = input.text("url").to_owned();
            let wait =
                match input.choice("wait_until", &["load", "domcontentloaded", "networkidle0"]) {
                    1 => act::Wait::DomContentLoaded,
                    2 => act::Wait::NetworkIdle,
                    _ => act::Wait::Load,
                };
            let timeout = input.whole("timeout_ms", true, Some(120_000));
            input.accept()?;
            act::navigate_tool(&mut slot, files, &url, wait, timeout.unwrap_or(30_000)).await
        }
        EVALUATE => {
            let script = input.text("script").to_owned();
            input.accept()?;
            return match act::evaluate_tool(&mut slot, files, &script).await {
                Ok(value) => {
                    // `script.slice(0, 100)`: the first 100 UTF-16 units.
                    let (mut snippet, mut units) = (String::new(), 0);
                    for ch in script.chars() {
                        units += ch.len_utf16();
                        if units > 100 {
                            break;
                        }
                        snippet.push(ch);
                    }
                    let details = [
                        ("scriptSnippet", Noted::Text(&snippet)),
                        ("hasResult", Noted::Flag(true)),
                    ];
                    files.audit("BROWSER_EVALUATE", &details);
                    serde_json::to_string_pretty(&masked(value, &mask))
                        .map_err(|e| refuse(e.to_string()))
                }
                Err(message) => Err(refuse(message)),
            };
        }
        CLICK => {
            let selector = input.text("selector").to_owned();
            let timeout = input.whole("timeout_ms", true, Some(60_000));
            input.accept()?;
            act::click_tool(&mut slot, files, &selector, timeout.unwrap_or(10_000)).await
        }
        TYPE => {
            let selector = input.text("selector").to_owned();
            let text = input.any("text").to_owned();
            let clear = input.flag("clear");
            let timeout = input.whole("timeout_ms", true, Some(60_000));
            input.accept()?;
            act::type_tool(
                &mut slot,
                files,
                &selector,
                &text,
                clear,
                timeout.unwrap_or(10_000),
            )
            .await
        }
        SCREENSHOT => {
            let path = input.maybe("path").map(str::to_owned);
            let full_page = input.flag("full_page");
            input.accept()?;
            act::screenshot_tool(&mut slot, files, path.as_deref(), full_page, cwd).await
        }
        NEW_TAB => {
            let url = input.maybe("url").map(str::to_owned);
            input.accept()?;
            act::new_tab_tool(&mut slot, files, url.as_deref()).await
        }
        _ => Err("Unknown browser tool".to_owned()),
    };
    if let Ok(fields) = &outcome {
        record(files, tool, fields, chosen.as_deref());
    }
    outcome
        .map(|fields| Json::Map(fields).pretty(&mask))
        .map_err(refuse)
}

/// The server is stopping: the browser it started goes with it, an attached one is let go.
pub async fn shutdown() {
    let mut slot = SESSION.lock().await;
    let _ = close(&mut slot, None).await;
}
