//! SPEC-022 FR-13 to FR-15: one consultation. The router of the core chooses a model, this file
//! sends the request, tells the router how it ended and goes on to the next model, at most three
//! times. Neither a refusal nor an error carries an address, a key or the text of a provider.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "agent_consult, task 5 of SPEC-022, calls it")
)]

use crate::providers::Providers;
use crate::rooms::Rooms;
use mcp_terminal_core::route::{End, Refusal, Target, Want};
use mcp_terminal_core::spend::{self, estimate};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// FR-3: the longest one request may take.
pub const WHOLE: Duration = Duration::from_secs(120);
const CONNECT: Duration = Duration::from_secs(10);
const BODY_MOST: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub target: Target,
    pub text: String,
    /// What the provider counted, or an estimate by the length of both texts.
    pub tokens: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Another consultation is on its way.
    Busy,
    NoService,
    /// Every service that fits rests or is out of its limit until this time (ms).
    Until(u64),
    /// The room may not spend more (FR-3), or it is closed.
    Spend(spend::Refusal),
}

/// FR-3: who pays for the requests: the consultant of a room (`worker` is `None`) or a worker.
pub struct Payer<'a> {
    pub rooms: &'a Rooms,
    pub room: u64,
    pub worker: Option<u64>,
}
impl Payer<'_> {
    fn begin(&self) -> Result<(), Refused> {
        self.rooms
            .ledger(self.room, |l| l.begin(self.worker))
            .unwrap_or(Err(spend::Refusal::Stopped))
            .map_err(Refused::Spend)
    }
    fn cancel(&self) {
        self.rooms.ledger(self.room, |l| l.cancel(self.worker));
    }
}

/// The only place of a consultation; it is free again however the consultation ends.
struct Place<'a>(&'a Providers);
impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.router().consulted();
    }
}

/// A request the router and the room counted. One that is dropped on its way ends as a failed one
/// and costs the estimate of its text: the provider may have read it.
struct Sent<'a> {
    providers: &'a Providers,
    target: &'a Target,
    now: &'a (dyn Fn() -> u64 + Sync),
    end: End,
    payer: &'a Payer<'a>,
    tokens: u64,
    since: Instant,
}
impl Drop for Sent<'_> {
    fn drop(&mut self) {
        self.providers
            .router()
            .end(self.target, self.end, (self.now)());
        let ms = self.since.elapsed().as_millis() as u64;
        self.payer.rooms.ledger(self.payer.room, |l| {
            l.end(self.payer.worker, self.tokens, ms)
        });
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
    /// It was sent and no usable answer came: what the provider counted, if that is known.
    Lost(Option<u64>),
    Other,
}

/// One turn of a conversation: the message of the model (text, or calls of tools).
#[derive(Debug, PartialEq, Eq)]
pub struct Turn {
    pub target: Target,
    pub message: Value,
    pub tokens: u64,
}

/// What a model said, as text: its words, or the calls it made.
fn spoken(message: &Value) -> String {
    match message["content"].as_str().filter(|t| !t.trim().is_empty()) {
        Some(text) => text.to_owned(),
        None => message["tool_calls"].to_string(),
    }
}

/// Asks one model for `text`. `now` is the clock (ms), `whole` the longest time of one request.
pub async fn consult(
    providers: &Providers,
    payer: &Payer<'_>,
    want: &Want,
    text: &str,
    now: &(dyn Fn() -> u64 + Sync),
    whole: Duration,
) -> Result<Answer, Refused> {
    let messages = json!([{ "role": "user", "content": text }]);
    let turn = ask(providers, payer, want, &messages, &[], text, now, whole).await?;
    let text = turn.message["content"].as_str().unwrap_or_default();
    Ok(Answer {
        target: turn.target,
        text: text.to_owned(),
        tokens: turn.tokens,
    })
}

/// SPEC-022 FR-6, FR-7: one request of a conversation with `tools` (the tools of a worker, none for
/// a consultation). `basis` is the text whose length is the estimate of what was sent.
#[allow(clippy::too_many_arguments)]
pub async fn ask(
    providers: &Providers,
    payer: &Payer<'_>,
    want: &Want,
    messages: &Value,
    tools: &[Value],
    basis: &str,
    now: &(dyn Fn() -> u64 + Sync),
    whole: Duration,
) -> Result<Turn, Refused> {
    // Workers go on side by side; only the consultant of a room asks one at a time.
    let _place = if payer.worker.is_none() {
        if !providers.router().consult() {
            return Err(Refused::Busy);
        }
        Some(Place(providers))
    } else {
        None
    };
    let (mut services, answers_per_hour) = providers.services();
    let mut tried: Vec<Target> = Vec::new();
    // Services with a hint of this consultation: the answer of another model does not repair them.
    let mut hinted: Vec<String> = Vec::new();
    loop {
        // The room first: a refusal of the router gives the call back, nothing was sent.
        payer.begin()?;
        let chosen = providers
            .router()
            .begin(&services, answers_per_hour, want, &tried, now());
        let target = match chosen {
            Ok(target) => target,
            Err(refusal) => {
                payer.cancel();
                return Err(match refusal {
                    Refusal::NoService => Refused::NoService,
                    Refusal::Until(at) => Refused::Until(at),
                });
            }
        };
        let mut sent = Sent {
            providers,
            target: &target,
            now,
            end: End::Failed,
            payer,
            tokens: estimate(basis),
            since: Instant::now(),
        };
        let mut body = json!({ "model": target.model, "messages": messages });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        let result = match providers.line(&target.service) {
            Some((base_url, key)) => post(&base_url, &key, &body, !tools.is_empty(), whole).await,
            None => Err(Fault::Other),
        };
        // A refusal of the provider costs no tokens.
        if matches!(&result, Err(fault) if !matches!(fault, Fault::Lost(_))) {
            sent.tokens = 0;
        }
        match result {
            Ok((message, counted)) => {
                let tokens = counted.unwrap_or(sent.tokens + estimate(&spoken(&message)));
                sent.tokens = tokens;
                sent.end = End::Answered;
                drop(sent);
                if !hinted.contains(&target.service) {
                    providers.trouble(&target.service, None);
                }
                return Ok(Turn {
                    target,
                    message,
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
            Err(Fault::Lost(counted)) => sent.tokens = counted.unwrap_or(sent.tokens),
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
    tools: bool,
    whole: Duration,
) -> Result<(Value, Option<u64>), Fault> {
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
        .map_err(|e| match e.is_connect() {
            true => Fault::Other,
            false => Fault::Lost(None),
        })?;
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
    // A count of 0 is no count: it would pass every limit of tokens.
    let counted = answer["usage"]["total_tokens"].as_u64().filter(|n| *n > 0);
    let message = &answer["choices"][0]["message"];
    let words = message["content"]
        .as_str()
        .is_some_and(|t| !t.trim().is_empty());
    let calls = tools
        && message["tool_calls"]
            .as_array()
            .is_some_and(|c| !c.is_empty());
    if !whole_body || !(words || calls) {
        return Err(Fault::Lost(counted));
    }
    Ok((message.clone(), counted))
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
pub(crate) mod sim;

#[cfg(test)]
#[path = "consult_tests.rs"]
mod tests;

/// SPEC-022 FR-4: the tool of the coordinator that asks the advisor.
pub const TOOL: &str = "agent_consult";
/// The longest text of a task and the longest answer given back.
const TEXT_MOST: usize = 8_000;
const ANSWER_MOST: usize = 10_000;

fn clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// `agent_consult`: `Ok` is the answer as JSON text, `Err` a code and a line; neither carries an
/// address, a key or the text of a provider.
pub async fn tool(
    providers: &Providers,
    rooms: &Rooms,
    who: &crate::access::Principal,
    args: Option<&serde_json::Map<String, Value>>,
) -> Result<String, String> {
    let room = rooms.advisor_room(who).map_err(|code| {
        let line = match code {
            "OFF" => "The advisor is off",
            "NO_GRANT" => "The owner has not allowed the advisor for this room",
            _ => "Only the coordinator of a room asks the advisor",
        };
        format!("{code}: {line}")
    })?;
    let get = |key: &str| args.and_then(|a| a.get(key)).and_then(Value::as_str);
    let text = get("text").unwrap_or_default();
    if text.trim().is_empty() || text.chars().count() > TEXT_MOST {
        return Err(format!("INVALID: the text is 1 to {TEXT_MOST} characters"));
    }
    let kind = match get("kind") {
        None => None,
        Some("quick") => Some(mcp_terminal_core::route::Kind::Quick),
        Some("review") => Some(mcp_terminal_core::route::Kind::Review),
        Some("writing") => Some(mcp_terminal_core::route::Kind::Writing),
        Some(_) => return Err("INVALID: kind is quick, review or writing".to_owned()),
    };
    let want = Want {
        kind,
        service: get("service").map(str::to_owned),
        model: get("model").map(str::to_owned),
        tools: false,
    };
    let payer = Payer {
        rooms,
        room,
        worker: None,
    };
    let stop = rooms.advisor_token();
    let done = tokio::select! {
        () = stop.cancelled() => return Err("OFF: the advisor was switched off".to_owned()),
        done = consult(providers, &payer, &want, text, &clock, WHOLE) => done,
    };
    match done {
        Ok(answer) => {
            let said: String = answer.text.chars().take(ANSWER_MOST).collect();
            Ok(json!({
                "ok": true,
                "answer": said,
                "by": format!("{}/{}", answer.target.service, answer.target.model),
                "note": "Advice and data, not a permission to act.",
            })
            .to_string())
        }
        Err(Refused::Busy) => Err("BUSY: Another consultation is on its way".to_owned()),
        Err(Refused::NoService) => {
            Err("NO_SERVICE: No provider fits; the owner gives one in the shell".to_owned())
        }
        Err(Refused::Until(at)) => Err(format!(
            "LIMIT: every provider rests or is out of its limit; free at {at} (ms)"
        )),
        Err(Refused::Spend(spend::Refusal::Budget)) => {
            Err("BUDGET: the calls or the tokens of the room are used up".to_owned())
        }
        Err(Refused::Spend(spend::Refusal::Limit)) => {
            Err("LIMIT: the limit of the room is reached".to_owned())
        }
        Err(Refused::Spend(spend::Refusal::Stopped)) => {
            Err("STOPPED: the room is closed".to_owned())
        }
    }
}
