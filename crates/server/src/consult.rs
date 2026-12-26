//! SPEC-022 FR-13 to FR-15: one consultation. The router of the core chooses a model, this file
//! sends the request, tells the router how it ended and goes on to the next model, at most three
//! times. Neither a refusal nor an error carries an address, a key or the text of a provider.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "agent_consult, task 5 of SPEC-022, calls it")
)]

use crate::providers::Providers;
use mcp_terminal_core::route::{End, Refusal, Target, Want};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::time::Duration;

/// FR-3: the longest one request may take.
pub const WHOLE: Duration = Duration::from_secs(120);
const CONNECT: Duration = Duration::from_secs(10);
const BODY_MOST: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub target: Target,
    pub text: String,
    /// What the provider counted, if it did.
    pub tokens: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Another consultation is on its way.
    Busy,
    NoService,
    /// Every service that fits rests or is out of its limit until this time (ms).
    Until(u64),
}

/// The only place of a consultation; it is free again however the consultation ends.
struct Place<'a>(&'a Providers);
impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.router().consulted();
    }
}

/// A request the router counted. A request that is dropped on its way ends as a failed one.
struct Sent<'a> {
    providers: &'a Providers,
    target: &'a Target,
    now: &'a (dyn Fn() -> u64 + Sync),
    end: End,
}
impl Drop for Sent<'_> {
    fn drop(&mut self) {
        self.providers
            .router()
            .end(self.target, self.end, (self.now)());
    }
}

/// How one request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Busy,
    Spent,
    /// 401: the key is wrong for every model of the service.
    Key,
    /// 404: the address is wrong, or only the name of this model.
    Missing,
    Other,
}

/// Asks one model for `text`. `now` is the clock (ms), `whole` the longest time of one request.
pub async fn consult(
    providers: &Providers,
    want: &Want,
    text: &str,
    now: &(dyn Fn() -> u64 + Sync),
    whole: Duration,
) -> Result<Answer, Refused> {
    if !providers.router().consult() {
        return Err(Refused::Busy);
    }
    let _place = Place(providers);
    let (mut services, answers_per_hour) = providers.services();
    let mut tried: Vec<Target> = Vec::new();
    // Services with a hint of this consultation: the answer of another model does not repair them.
    let mut hinted: Vec<String> = Vec::new();
    loop {
        let chosen = providers
            .router()
            .begin(&services, answers_per_hour, want, &tried, now());
        let target = chosen.map_err(|refusal| match refusal {
            Refusal::NoService => Refused::NoService,
            Refusal::Until(at) => Refused::Until(at),
        })?;
        let mut sent = Sent {
            providers,
            target: &target,
            now,
            end: End::Failed,
        };
        let body = json!({
            "model": target.model,
            "messages": [{ "role": "user", "content": text }]
        });
        let result = match providers.line(&target.service) {
            Some((base_url, key)) => post(&base_url, &key, &body, whole).await,
            None => Err(Fault::Other),
        };
        match result {
            Ok((text, tokens)) => {
                sent.end = End::Answered;
                drop(sent);
                if !hinted.contains(&target.service) {
                    providers.trouble(&target.service, None);
                }
                return Ok(Answer {
                    target,
                    text,
                    tokens,
                });
            }
            Err(Fault::Busy) => sent.end = End::ModelBusy,
            Err(Fault::Spent) => sent.end = End::ServiceSpent,
            Err(Fault::Key) => {
                providers.trouble(&target.service, Some("401: check the key"));
                // Do not spend the other attempts on the same key.
                services.retain(|s| s.id != target.service);
            }
            Err(Fault::Missing) => {
                let hint = "404: check the Base URL and the name of the model";
                providers.trouble(&target.service, Some(hint));
                hinted.push(target.service.clone());
            }
            Err(Fault::Other) => {}
        }
        drop(sent);
        tried.push(target);
    }
}

/// One request. The key goes only to the address the owner gave: a redirect is not followed.
async fn post(
    base_url: &str,
    key: &str,
    body: &Value,
    whole: Duration,
) -> Result<(String, Option<u64>), Fault> {
    let mut client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT)
        .timeout(whole);
    // `http` is allowed for this computer only, and a proxy would be another computer.
    if base_url.starts_with("http://") {
        client = client.no_proxy();
    }
    let client = client.build().map_err(|_| Fault::Other)?;
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut response = client
        .post(url)
        .bearer_auth(key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| Fault::Other)?;
    let status = response.status();
    let mut bytes = Vec::new();
    let mut whole_body = true;
    while let Ok(chunk) = response.chunk().await.inspect_err(|_| whole_body = false) {
        let Some(chunk) = chunk else { break };
        if bytes.len() + chunk.len() > BODY_MOST {
            whole_body = false;
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if !status.is_success() {
        return Err(fault(status, &answer));
    }
    let text = answer["choices"][0]["message"]["content"]
        .as_str()
        .filter(|t| whole_body && !t.trim().is_empty())
        .ok_or(Fault::Other)?;
    Ok((text.to_owned(), answer["usage"]["total_tokens"].as_u64()))
}

/// FR-14: what an error status means for the model and the service.
fn fault(status: StatusCode, answer: &Value) -> Fault {
    let error = &answer["error"];
    let spent = [&error["code"], &error["type"]]
        .iter()
        .filter_map(|v| v.as_str())
        .any(|v| v.contains("quota") || v.contains("billing") || v.contains("balance"));
    match status.as_u16() {
        402 => Fault::Spent,
        403 | 429 if spent => Fault::Spent,
        429 | 503 => Fault::Busy,
        401 => Fault::Key,
        404 => Fault::Missing,
        _ => Fault::Other,
    }
}

#[cfg(test)]
#[path = "../tests/common/provider.rs"]
#[allow(dead_code)]
mod sim;

#[cfg(test)]
#[path = "consult_tests.rs"]
mod tests;
