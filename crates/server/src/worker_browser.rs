//! SPEC-022 FR-9 (task 9): the browser of a worker. Only with the permission of the owner (the grant
//! says browser), only `http://localhost`, `http://127.0.0.1` and files inside its folder, hidden
//! (headless), in a context of its own with nothing of the owner in it. Any other address is refused
//! with URL_DENIED and no card, before the browser is touched; a page that ends up at such an address
//! (a redirect, a script) is sent to a blank page and its text is not given.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "agent_work, task 10 of SPEC-022, calls it")
)]

use crate::browser::{self, CLOSE, GET_CONTENT, LIST_TABS, NAVIGATE, OPEN};
use crate::files::Files;
use crate::worker_files::confine;
use serde_json::{Map, Value, json};
use std::net::Ipv4Addr;
use std::sync::Arc;
use url::{Host, Url};

/// The browser tools a worker has: it opens, goes to an address, reads and closes.
pub const TOOLS: [&str; 4] = [OPEN, NAVIGATE, GET_CONTENT, CLOSE];
const PAGE_MOST: u64 = 1 << 20;

/// `Ok` when a worker may see `raw`; the refusal otherwise.
pub fn allowed(raw: &str, folder: &str) -> Result<(), String> {
    let denied = || {
        Err(
            "URL_DENIED: a worker opens only http://localhost, http://127.0.0.1 and files inside its folder"
                .to_owned(),
        )
    };
    let Ok(url) = Url::parse(raw.trim()) else {
        return denied();
    };
    if !url.username().is_empty() || url.password().is_some() {
        return denied();
    }
    match url.scheme() {
        "http" => match url.host() {
            Some(Host::Domain("localhost")) => Ok(()),
            Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST => Ok(()),
            _ => denied(),
        },
        "file" => match url.to_file_path() {
            Ok(path) if confine(folder, &path.to_string_lossy()).is_ok() => Ok(()),
            _ => denied(),
        },
        _ => denied(),
    }
}

pub struct WorkerBrowser {
    files: Arc<Files>,
    folder: String,
    label: String,
}

impl WorkerBrowser {
    /// `None` unless the owner granted the browser.
    pub fn new(files: Arc<Files>, folder: &str, label: &str, granted: bool) -> Option<Self> {
        granted.then(|| Self {
            files,
            folder: folder.to_owned(),
            label: label.to_owned(),
        })
    }

    pub fn owns(name: &str) -> bool {
        TOOLS.contains(&name)
    }

    /// The definitions the model gets.
    pub fn tools(&self) -> Vec<Value> {
        let tool = |name: &str, text: &str, with_url: bool| {
            let properties = if with_url {
                json!({ "url": { "type": "string" } })
            } else {
                json!({})
            };
            json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": text,
                    "parameters": {
                        "type": "object",
                        "properties": properties,
                        "required": if with_url { json!(["url"]) } else { json!([]) }
                    }
                }
            })
        };
        vec![
            tool(
                OPEN,
                "Open a page in your own hidden browser: http://localhost, http://127.0.0.1 or a file in your folder.",
                true,
            ),
            tool(
                NAVIGATE,
                "Go to another page, the same addresses only.",
                true,
            ),
            tool(GET_CONTENT, "Read the text of the page.", false),
            tool(CLOSE, "Close your tabs.", false),
        ]
    }

    pub async fn call(&self, name: &str, args: &Value) -> Result<String, String> {
        if !Self::owns(name) {
            return Err(format!("UNKNOWN_TOOL: {name} is not a tool of this worker"));
        }
        let mut given = Map::new();
        if name == OPEN || name == NAVIGATE {
            let url = args["url"].as_str().unwrap_or_default().trim();
            allowed(url, &self.folder)?;
            given.insert("url".to_owned(), json!(url));
            if name == OPEN {
                given.insert("headless".to_owned(), json!(true));
            }
        }
        let result = self.go(name, &given).await;
        if name != CLOSE && self.strayed(name, &result).await {
            let mut blank = Map::new();
            blank.insert("url".to_owned(), json!("about:blank"));
            let _ = self.go(NAVIGATE, &blank).await;
            return Err(
                "URL_DENIED: the page is at an address a worker may not see; it was sent to a blank page"
                    .to_owned(),
            );
        }
        result
    }

    /// Is the page, or a tab of the worker, at an address the worker may not see? What the answer
    /// of open and navigate tells is the page; the text of a page does not tell, so the tabs do. If
    /// the browser cannot say, the text is not given.
    async fn strayed(&self, name: &str, result: &Result<String, String>) -> bool {
        let refused = |url: &str| url != "about:blank" && allowed(url, &self.folder).is_err();
        if name == GET_CONTENT {
            return match self.go(LIST_TABS, &Map::new()).await {
                Ok(tabs) => page_urls(&tabs).iter().any(|url| refused(url)),
                Err(_) => true,
            };
        }
        page_url(result.as_ref().unwrap_or_else(|text| text)).is_some_and(|url| refused(&url))
    }
    async fn go(&self, name: &str, given: &Map<String, Value>) -> Result<String, String> {
        browser::call(
            &self.files,
            name,
            Some(given),
            PAGE_MOST,
            &self.folder,
            Some(&self.label),
        )
        .await
    }
}

/// Where the page is, as the answer of the browser tells.
fn page_url(answer: &str) -> Option<String> {
    serde_json::from_str::<Value>(answer)
        .ok()?
        .get("url")?
        .as_str()
        .map(str::to_owned)
}

/// The addresses of the tabs, as the answer of browser_list_tabs tells.
fn page_urls(answer: &str) -> Vec<String> {
    serde_json::from_str::<Value>(answer)
        .ok()
        .and_then(|v| v.get("tabs").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|tab| tab.get("url").and_then(Value::as_str).map(str::to_owned))
        .collect()
}
#[cfg(test)]
#[path = "worker_browser_tests.rs"]
mod tests;
