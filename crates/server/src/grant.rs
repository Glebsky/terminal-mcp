//! SPEC-022 FR-5, FR-16, FR-18: the grant of a worker on the server. The rules are
//! `mcp_terminal_core::grant`; here are the places of this computer a folder must not be, the
//! check of a proposed grant against the providers and the file layer, the commands of the owner
//! (`room:grant`, `room:grant_decline`, `room:grant_revoke`) and the tool of the coordinator, who
//! only proposes. A grant lives in its room: it is kept with it and goes with it.
use crate::{access::Principal, files::Files, providers::Providers, rooms::Rooms};
use mcp_terminal_core::{
    grant::{Access, Grant, Grants, Places, Refusal, folder_denied},
    paths,
};
use serde_json::{Map, Value, json};

/// The tool of the coordinator: it proposes a grant, the owner gives it.
pub const TOOL: &str = "agent_grant";

const FOLDER_LINE: &str = "The folder of a worker is one existing project folder inside the allowed area, given as an absolute path: not a drive, the profile, Desktop, Documents, Downloads, AppData, a system folder or a folder of the server";

type Refused = (&'static str, String);

/// FR-16: the places of this computer, from its environment.
pub fn places() -> Places {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let system = [
        "SystemRoot",
        "windir",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
    ]
    .iter()
    .filter_map(|name| var(name))
    .collect();
    let mut server = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        server.push(dir.to_string_lossy().into_owned());
    }
    if let Some(local) = var("LOCALAPPDATA") {
        server.push(format!(
            "{}\\MCP Terminal Data",
            local.trim_end_matches('\\')
        ));
    }
    Places {
        profile: var("USERPROFILE"),
        system,
        server,
    }
}

/// The folder as the file layer spells it, or `FOLDER_DENIED`: it is judged as it was given and
/// as it resolved.
fn folder(files: &Files, raw: &str) -> Result<String, Refused> {
    let denied = || ("FOLDER_DENIED", FOLDER_LINE.to_owned());
    let places = places();
    let raw = raw.trim();
    if !paths::is_absolute(raw) || folder_denied(raw, &places) {
        return Err(denied());
    }
    let root = files.workspace().root().to_owned();
    let resolved = files.terminal_cwd(raw, &root).map_err(|_| denied())?;
    if folder_denied(&resolved, &places) {
        return Err(denied());
    }
    Ok(resolved)
}

/// SPEC-021-rooms-2 FR-17: the folders a worker is refused (FR-16 of SPEC-022) are refused to a member
/// of a room too; `resolved` is the folder as the file layer spells it.
pub fn forbidden(resolved: &str) -> bool {
    folder_denied(resolved, &places())
}

/// A grant as a frame of the owner or the arguments of the tool name it, checked against the
/// providers of the owner and the folders of this computer. The level is `full` when not named
/// (FR-18).
fn draft(v: &Value, files: &Files, providers: &Providers) -> Result<Grant, Refused> {
    let invalid = |line: &str| ("INVALID", line.to_owned());
    let given = |key: &str| v.get(key).filter(|x| !x.is_null());
    let text = |key: &str| {
        given(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let (service, model) = (text("service"), text("model"));
    if service.is_empty() || model.is_empty() {
        return Err(invalid("service and model are named"));
    }
    let access = match given("access") {
        None => Access::Full,
        Some(level) => level
            .as_str()
            .and_then(Access::parse)
            .ok_or_else(|| invalid("access is read, write or full"))?,
    };
    let commands = match given("commands") {
        None => Vec::new(),
        Some(list) => list
            .as_array()
            .and_then(|list| {
                list.iter()
                    .map(|c| c.as_str().map(str::to_owned))
                    .collect::<Option<Vec<String>>>()
            })
            .ok_or_else(|| invalid("commands is a list of texts"))?,
    };
    let browser = match given("browser") {
        None => false,
        Some(on) => on
            .as_bool()
            .ok_or_else(|| invalid("browser is true or false"))?,
    };
    let steps = match given("steps") {
        None => 0,
        Some(n) => n
            .as_u64()
            .ok_or_else(|| invalid("steps is a whole number, 0 for no limit"))?,
    };
    let offered = providers
        .services()
        .0
        .iter()
        .any(|s| s.id == service && s.models.iter().any(|m| m.name == model));
    if !offered {
        return Err((
            "NO_SERVICE",
            "The owner gave no such provider with this model".to_owned(),
        ));
    }
    let folder = folder(files, &text("folder"))?;
    Ok(Grant {
        service,
        model,
        folder,
        access,
        commands,
        browser,
        steps,
    })
}

fn refusal(refused: Refusal) -> Refused {
    match refused {
        Refusal::Full => (
            "FULL",
            "Eight grants, or eight proposals, are held by the room already".to_owned(),
        ),
        Refusal::Unknown => ("NOT_FOUND", "No such proposal".to_owned()),
        Refusal::Raise => (
            "RAISE",
            "A proposal is confirmed at its level or a lower one".to_owned(),
        ),
        Refusal::Shape => (
            "INVALID",
            "At most 32 commands of at most 200 characters, none empty, and only with full"
                .to_owned(),
        ),
    }
}

/// The card of a grant: what the owner sees before and after the confirmation (FR-18).
fn card(id: u64, grant: &Grant) -> Value {
    json!({
        "id": id,
        "service": grant.service,
        "model": grant.model,
        "folder": grant.folder,
        "access": grant.access.name(),
        "commands": grant.commands,
        "browser": grant.browser,
        "steps": grant.steps,
    })
}

fn cards(grants: &std::collections::BTreeMap<u64, Grant>) -> Vec<Value> {
    grants.iter().map(|(id, g)| card(*id, g)).collect()
}

/// For the window: what waits for the owner and what is granted.
pub fn shown(grants: &Grants) -> Value {
    json!({ "proposed": cards(&grants.proposed), "live": cards(&grants.live) })
}

/// For the disk.
pub fn kept(grants: &Grants) -> Value {
    json!({ "next": grants.next, "proposed": cards(&grants.proposed), "live": cards(&grants.live) })
}

/// From the disk. A room kept before the grants has none; a row that cannot be read is dropped,
/// which takes a grant away and never gives one.
pub fn unkept(v: &Value) -> Grants {
    let rows = |key: &str| {
        v[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let text = |k: &str| row[k].as_str().map(str::to_owned);
                Some((
                    row["id"].as_u64()?,
                    Grant {
                        service: text("service")?,
                        model: text("model")?,
                        folder: text("folder")?,
                        access: Access::parse(row["access"].as_str()?)?,
                        commands: row["commands"]
                            .as_array()?
                            .iter()
                            .map(|c| c.as_str().map(str::to_owned))
                            .collect::<Option<Vec<String>>>()?,
                        browser: row["browser"].as_bool()?,
                        steps: row["steps"].as_u64()?,
                    },
                ))
            })
            .collect::<std::collections::BTreeMap<u64, Grant>>()
    };
    let (proposed, live) = (rows("proposed"), rows("live"));
    let highest = proposed
        .keys()
        .chain(live.keys())
        .copied()
        .max()
        .unwrap_or(0);
    Grants {
        next: v["next"].as_u64().unwrap_or(0).max(highest),
        proposed,
        live,
    }
}

fn fail((code, line): Refused) -> Value {
    json!({ "ok": false, "error": code, "message": line })
}

/// Whether `frame` is a command of the owner about grants.
pub fn handles(frame: &Value) -> bool {
    matches!(
        frame["type"].as_str(),
        Some("room:grant" | "room:grant_decline" | "room:grant_revoke" | "room:worker_stop")
    )
}

/// One command of the owner; the answer is `room:result` with the same `request_id`.
pub fn command(files: &Files, providers: &Providers, rooms: &Rooms, frame: &Value) -> Value {
    let mut answer = owner(files, providers, rooms, frame);
    answer["type"] = json!("room:result");
    answer["request_id"] = frame["request_id"].clone();
    answer
}

fn owner(files: &Files, providers: &Providers, rooms: &Rooms, frame: &Value) -> Value {
    if !rooms.grants_open() {
        return fail(("OFF", "Subagents are off".to_owned()));
    }
    let room = frame["room"].as_u64().unwrap_or(0);
    let no_room = || fail(("NOT_FOUND", "No such room".to_owned()));
    let number = |key: &str| frame[key].as_u64().unwrap_or(0);
    match frame["type"].as_str().unwrap_or_default() {
        "room:grant_decline" => match rooms.grants(room, |g| g.decline(number("proposal"))) {
            Some(true) => json!({ "ok": true, "room": room }),
            Some(false) => fail(refusal(Refusal::Unknown)),
            None => no_room(),
        },
        "room:worker_stop" => match rooms.stop_worker(room, number("worker")) {
            true => json!({ "ok": true, "room": room }),
            false => fail(("NOT_FOUND", "No such worker".to_owned())),
        },
        "room:grant_revoke" => match rooms.grants(room, |g| g.revoke(number("worker"))) {
            Some(true) => json!({ "ok": true, "room": room }),
            Some(false) => fail(("NOT_FOUND", "No such grant".to_owned())),
            None => no_room(),
        },
        _ => {
            let outcome = if frame.get("proposal").is_some_and(|p| !p.is_null()) {
                let access = match frame.get("access").filter(|a| !a.is_null()) {
                    None => None,
                    Some(level) => match level.as_str().and_then(Access::parse) {
                        Some(level) => Some(level),
                        None => {
                            return fail(("INVALID", "access is read, write or full".to_owned()));
                        }
                    },
                };
                let id = number("proposal");
                rooms.grants(room, |g| {
                    // The folder is judged again: the proposal may have waited on disk.
                    if let Some(waiting) = g.proposed.get(&id) {
                        folder(files, &waiting.folder)?;
                    }
                    let worker = g.confirm(id, access).map_err(refusal)?;
                    Ok((worker, g.live[&worker].clone()))
                })
            } else {
                let grant = match draft(frame, files, providers) {
                    Ok(grant) => grant,
                    Err(refused) => return fail(refused),
                };
                rooms.grants(room, |g| {
                    let worker = g.issue(grant.clone()).map_err(refusal)?;
                    Ok((worker, grant))
                })
            };
            match outcome {
                Some(Ok((worker, grant))) => {
                    json!({ "ok": true, "room": room, "worker": worker, "grant": card(worker, &grant) })
                }
                Some(Err(refused)) => fail(refused),
                None => no_room(),
            }
        }
    }
}

/// `agent_grant`: the coordinator of a room proposes a grant. `Ok` is the number of the proposal
/// as JSON text; nothing is granted by it.
pub fn tool(
    files: &Files,
    providers: &Providers,
    rooms: &Rooms,
    who: &Principal,
    args: Option<&Map<String, Value>>,
) -> Result<String, String> {
    let room = rooms.coordinator_room(who).map_err(|code| {
        let line = match code {
            "OFF" => "Subagents are off",
            _ => "Only the coordinator of a room proposes a grant",
        };
        format!("{code}: {line}")
    })?;
    let told = |(code, line): Refused| format!("{code}: {line}");
    let asked = Value::Object(args.cloned().unwrap_or_default());
    let grant = draft(&asked, files, providers).map_err(told)?;
    match rooms.grants(room, |g| g.propose(grant)) {
        Some(Ok(id)) => Ok(json!({
            "ok": true,
            "proposal": id,
            "note": "Nothing is granted yet: the owner confirms it in the window and may lower the level.",
        })
        .to_string()),
        Some(Err(refused)) => Err(told(refusal(refused))),
        None => Err("NOT_FOUND: No such room".to_owned()),
    }
}
