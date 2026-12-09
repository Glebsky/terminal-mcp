//! The other six browser tools (SPEC-011 R4b, FR-7, owner's decision of 09.12.2026 to port all 12):
//! navigate, evaluate, click, type, screenshot, new tab, as `src/tools/browser.ts` does them.
use super::{Fields, NO_SESSION, Session, ensure_browser, ensure_page, err, evaluate, title};
use crate::files::Files;
use crate::files::Noted;
use base64::Engine;
use chromiumoxide::{
    Page, cdp::browser_protocol::page::CaptureScreenshotFormat, page::ScreenshotParams,
};
use mcp_terminal_core::json::Json;
use serde_json::Value;
use std::time::{Duration, Instant};

/// `waitUntil` of `page.goto`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wait {
    Load,
    DomContentLoaded,
    NetworkIdle,
}

/// `page.goto(url, { waitUntil, timeout })`: the navigation is sent, then the new document is waited for.
/// `None` where Puppeteer has no response (`about:blank`).
pub(super) async fn navigate(
    page: &Page,
    url: &str,
    wait: Wait,
    timeout_ms: u64,
) -> Result<Option<u64>, String> {
    let origin = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
    let before = origin(
        &evaluate(page, "performance.timeOrigin")
            .await
            .unwrap_or(Value::Null),
    );
    let sent = page.clone();
    let target = url.to_owned();
    let mut task =
        tokio::spawn(async move { sent.goto(target.as_str()).await.map(|_| ()).map_err(err) });
    let until = Instant::now() + Duration::from_millis(timeout_ms);
    let probe = "[performance.timeOrigin, document.readyState, (performance.getEntriesByType('navigation')[0] || {}).responseStatus || 0, performance.getEntriesByType('resource').length]";
    let (mut finished, mut quiet): (bool, Option<(f64, Instant)>) = (false, None);
    let outcome = loop {
        tokio::select! {
            done = &mut task, if !finished => {
                finished = true;
                if let Ok(Err(e)) = done
                    && e.contains("net::")
                {
                    break Err(format!("{} at {url}", e.trim_start_matches("Chrome error: ")));
                }
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
        if let Ok(Value::Array(v)) = evaluate(page, probe).await
            && v.len() == 4
            && origin(&v[0]) != before
        {
            let state = v[1].as_str().unwrap_or("loading");
            let status = v[2].as_u64().filter(|s| *s > 0).unwrap_or(200);
            let ready = match wait {
                Wait::DomContentLoaded => state != "loading",
                Wait::Load => state == "complete",
                // No new request for 500 ms after the load, as `networkidle0` asks.
                Wait::NetworkIdle => {
                    let count = v[3].as_f64().unwrap_or(0.0);
                    match quiet {
                        _ if state != "complete" => false,
                        Some((seen, since)) if seen == count => {
                            since.elapsed() >= Duration::from_millis(500)
                        }
                        _ => {
                            quiet = Some((count, Instant::now()));
                            false
                        }
                    }
                }
            };
            if ready {
                break Ok((url != "about:blank").then_some(status));
            }
        }
        if Instant::now() >= until {
            break Err(format!("Navigation timeout of {timeout_ms} ms exceeded"));
        }
    };
    task.abort();
    outcome
}

/// `waitForSelector(selector, { visible: true, timeout })`.
async fn wait_visible(page: &Page, selector: &str, timeout_ms: u64) -> Result<(), String> {
    let quoted = serde_json::to_string(selector).map_err(err)?;
    let probe = format!(
        "(() => {{ try {{ const el = document.querySelector({quoted}); if (!el) return false; const s = getComputedStyle(el); const r = el.getBoundingClientRect(); return s.visibility !== 'hidden' && r.width > 0 && r.height > 0; }} catch (e) {{ return 'ERR:' + e.message; }} }})()"
    );
    let until = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        match evaluate(page, &probe).await? {
            Value::Bool(true) => return Ok(()),
            Value::String(e) => return Err(e.trim_start_matches("ERR:").to_owned()),
            _ => {}
        }
        if Instant::now() >= until {
            return Err(format!("Waiting for selector `{selector}` failed"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub(super) async fn location(page: &Page) -> String {
    match evaluate(page, "location.href").await {
        Ok(Value::String(href)) => href,
        _ => page.url().await.ok().flatten().unwrap_or_default(),
    }
}

pub(super) async fn navigate_tool(
    slot: &mut Option<Session>,
    files: &Files,
    url: &str,
    wait: Wait,
    timeout_ms: u64,
) -> Result<Fields, String> {
    let full = super::policy::browser_url(url, files, super::NAVIGATE)?;
    let page = ensure_page(slot, files, None, false).await?;
    let status = navigate(&page, &full, wait, timeout_ms)
        .await?
        .unwrap_or(200);
    let named = page_title(&page).await;
    let details = [("url", Noted::Text(&full)), ("title", Noted::Text(&named))];
    files.audit("BROWSER_NAVIGATE", &details);
    Ok(vec![
        ("url", Json::Str(location(&page).await)),
        ("title", Json::Str(named)),
        ("status", Json::Num(status)),
    ])
}

async fn page_title(page: &Page) -> String {
    match evaluate(page, "document.title").await {
        Ok(Value::String(t)) => t,
        _ => String::new(),
    }
}

/// `browser_evaluate`, with the wrapper the reference runs in the page. The answer keeps the key order
/// of the page's own JSON, so it is printed from a JSON value, not from fixed fields.
pub(super) async fn evaluate_tool(
    slot: &mut Option<Session>,
    files: &Files,
    script: &str,
) -> Result<Value, String> {
    let page = ensure_page(slot, files, None, false).await?;
    let code = serde_json::to_string(script).map_err(err)?;
    let wrapped = format!(
        "(async (code) => {{ try {{ const AsyncFunction = Object.getPrototypeOf(async function () {{}}).constructor; const hasReturn = /\\breturn\\b/.test(code); const fn = new AsyncFunction(hasReturn ? code : `return (${{code}})`); const val = await fn(); if (val === undefined) return {{ ok: true, value: null }}; if (typeof val === 'object' && val !== null) {{ try {{ return {{ ok: true, value: JSON.parse(JSON.stringify(val)) }}; }} catch {{ return {{ ok: true, value: String(val) }}; }} }} return {{ ok: true, value: val }}; }} catch (err) {{ return {{ ok: false, message: err instanceof Error ? err.message : String(err) }}; }} }})({code})"
    );
    let answer = evaluate(&page, &wrapped).await?;
    if answer.get("ok") != Some(&Value::Bool(true)) {
        let message = answer
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Evaluation failed");
        return Err(message.to_owned());
    }
    let mut out = serde_json::Map::new();
    out.insert(
        "result".into(),
        answer.get("value").cloned().unwrap_or(Value::Null),
    );
    out.insert("url".into(), Value::String(location(&page).await));
    out.insert("title".into(), Value::String(page_title(&page).await));
    Ok(Value::Object(out))
}

pub(super) async fn click_tool(
    slot: &mut Option<Session>,
    files: &Files,
    selector: &str,
    timeout_ms: u64,
) -> Result<Fields, String> {
    let page = ensure_page(slot, files, None, false).await?;
    wait_visible(&page, selector, timeout_ms).await?;
    page.find_element(selector)
        .await
        .map_err(err)?
        .click()
        .await
        .map_err(err)?;
    Ok(vec![
        ("clicked", Json::Bool(true)),
        ("selector", Json::Str(selector.to_owned())),
        ("url", Json::Str(location(&page).await)),
        ("title", Json::Str(page_title(&page).await)),
    ])
}

pub(super) async fn type_tool(
    slot: &mut Option<Session>,
    files: &Files,
    selector: &str,
    text: &str,
    clear: bool,
    timeout_ms: u64,
) -> Result<Fields, String> {
    let page = ensure_page(slot, files, None, false).await?;
    wait_visible(&page, selector, timeout_ms).await?;
    let element = page.find_element(selector).await.map_err(err)?;
    if clear {
        // A triple click selects what is in the field; Backspace takes it out.
        element.click().await.map_err(err)?;
        let quoted = serde_json::to_string(selector).map_err(err)?;
        evaluate(
            &page,
            &format!("(el => {{ el.focus(); if (el.select) el.select(); else {{ const r = document.createRange(); r.selectNodeContents(el); const s = getSelection(); s.removeAllRanges(); s.addRange(r); }} }})(document.querySelector({quoted}))"),
        )
        .await?;
        element.press_key("Backspace").await.map_err(err)?;
    }
    element.focus().await.map_err(err)?;
    // As `keyboard.type` of Puppeteer: a character of the US layout is a key press, any other is inserted
    // as text.
    for ch in text.chars() {
        let one = ch.to_string();
        if chromiumoxide::keys::get_key_definition(&one).is_some() {
            element.press_key(&one).await.map_err(err)?;
        } else {
            page.execute(chromiumoxide::cdp::browser_protocol::input::InsertTextParams::new(one))
                .await
                .map_err(err)?;
        }
    }
    Ok(vec![
        ("typed", Json::Bool(true)),
        ("selector", Json::Str(selector.to_owned())),
        ("textLength", Json::Num(text.encode_utf16().count() as u64)),
    ])
}

pub(super) async fn screenshot_tool(
    slot: &mut Option<Session>,
    files: &Files,
    path: Option<&str>,
    full_page: bool,
    cwd: &str,
) -> Result<Fields, String> {
    let saved = match path {
        Some(p) => Some(files.browser_target(p, cwd, super::SCREENSHOT)?),
        None => None,
    };
    let page = ensure_page(slot, files, None, false).await?;
    let params = ScreenshotParams::builder()
        .format(CaptureScreenshotFormat::Png)
        .full_page(full_page)
        .build();
    let bytes = page.screenshot(params).await.map_err(err)?;
    if let Some(target) = &saved {
        if let Some(parent) = std::path::Path::new(target).parent() {
            std::fs::create_dir_all(parent).map_err(err)?;
        }
        std::fs::write(target, &bytes).map_err(err)?;
    }
    let mut fields = Vec::new();
    if let Some(target) = &saved {
        fields.push(("saved_to", Json::Str(target.clone())));
    }
    fields.push(("full_page", Json::Bool(full_page)));
    fields.push(("size_bytes", Json::Num(bytes.len() as u64)));
    fields.push(("encoding", Json::Str("image/png".to_owned())));
    if saved.is_none() {
        fields.push((
            "base64",
            Json::Str(base64::engine::general_purpose::STANDARD.encode(&bytes)),
        ));
    }
    Ok(fields)
}

pub(super) async fn new_tab_tool(
    slot: &mut Option<Session>,
    files: &Files,
    url: Option<&str>,
) -> Result<Fields, String> {
    let full = match url {
        Some(u) => Some(super::policy::browser_url(u, files, super::NEW_TAB)?),
        None => None,
    };
    let headless = slot.as_ref().is_some_and(|s| s.headless);
    ensure_browser(slot, files, headless, false).await?;
    let session = slot.as_mut().ok_or(NO_SESSION)?;
    let id = session.new_page().await?;
    session.active = Some(id.clone());
    let page = session.page(&id).await?;
    let mut status = Json::Null;
    if let Some(full) = &full
        && let Some(code) = navigate(&page, full, Wait::DomContentLoaded, 30_000).await?
    {
        status = Json::Num(code);
    }
    let _ = page.bring_to_front().await;
    let named = title(&page).await;
    Ok(vec![
        ("url", Json::Str(location(&page).await)),
        ("title", Json::Str(named)),
        ("status", status),
    ])
}
