//! SPEC-021, first slice: rooms of agents over the named tokens (`SWARM=on`). The room itself is the
//! model in `mcp_terminal_core::swarm`; here live the identities, the invitations, the five agent
//! tools and the owner's commands on the control pipe. Memory only: nothing is written to disk.
use crate::access::{Access, Principal};
use crate::files::Noted;
use mcp_terminal_core::swarm::{
    Approval, Error, GrantState, Phase, Plan, Room, SeatState, Subject, Transfer, WorkId,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// The agent tools, listed only with `SWARM=on` (FR-5).
pub const TOOLS: [&str; 5] = [
    "room_join",
    "room_board",
    "room_assign",
    "room_ack",
    "room_report",
];
/// The owner is the shell on the control pipe, never a token (FR-3).
const OWNER: Subject = Subject(0);
/// FR-7: agents in one room, the coordinator included, and rooms at once.
const AGENTS: usize = 8;
const ROOMS: usize = 16;
/// FR-4: an invitation lives ten minutes and is used once.
const INVITE_MS: u64 = 10 * 60 * 1000;
const ROLE: usize = 96;

fn now_ms() -> u64 {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MCP_ROOMS_NOW_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return ms;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn digest(code: &str) -> String {
    Sha256::digest(code.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn words(error: Error) -> (&'static str, &'static str) {
    match error {
        Error::Denied => ("DENIED", "Not allowed in this room"),
        Error::Closed => ("CLOSED", "The room is closed"),
        Error::Invalid => ("INVALID", "Empty or too long text, or a wrong value"),
        Error::Conflict => ("CONFLICT", "This id already holds something else"),
        Error::NotReady => ("NOT_READY", "Nothing to act on yet"),
        Error::Limit => ("LIMIT", "The room is full"),
    }
}

fn phase(phase: Phase) -> &'static str {
    match phase {
        Phase::Assigned => "assigned",
        Phase::Received => "received",
        Phase::Reported => "reported",
        Phase::Accepted => "accepted",
    }
}

struct Member {
    token: String,
    name: String,
}

struct Entry {
    room: Room,
    goal: String,
    coordinator: Subject,
    members: BTreeMap<Subject, Member>,
}

struct Invite {
    hash: String,
    room: u64,
    token: String,
    expires: u64,
    used: bool,
}

#[derive(Default)]
struct Inner {
    rooms: BTreeMap<u64, Entry>,
    subjects: BTreeMap<String, Subject>,
    next_room: u64,
    next_subject: u64,
    invites: Vec<Invite>,
}

impl Inner {
    fn subject(&mut self, token: &str) -> Subject {
        if let Some(s) = self.subjects.get(token) {
            return *s;
        }
        self.next_subject += 1;
        let s = Subject(self.next_subject);
        self.subjects.insert(token.to_owned(), s);
        s
    }
    fn entry(&mut self, room: u64) -> Result<&mut Entry, String> {
        self.rooms
            .get_mut(&room)
            .ok_or_else(|| "NOT_FOUND: No such room".to_owned())
    }
    /// A one-time code for `token` in `room` (FR-4); only its hash is kept.
    fn invite(&mut self, room: u64, token: &str) -> Option<String> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).ok()?;
        let code = format!(
            "room_{}",
            random
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let now = now_ms();
        self.invites.retain(|i| !i.used && i.expires > now);
        self.invites.push(Invite {
            hash: digest(&code),
            room,
            token: token.to_owned(),
            expires: now + INVITE_MS,
            used: false,
        });
        Some(code)
    }
}

pub struct Rooms {
    on: bool,
    access: Arc<Access>,
    inner: Mutex<Inner>,
}

fn fail(code: &str, message: &str) -> Value {
    json!({ "ok": false, "error": code, "message": message })
}

fn model(error: Error) -> Value {
    let (code, message) = words(error);
    fail(code, message)
}

impl Rooms {
    pub fn new(access: Arc<Access>, on: bool) -> Self {
        Self {
            on,
            access,
            inner: Mutex::new(Inner::default()),
        }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn note(&self, action: &str, room: u64, who: &str, outcome: &str) {
        self.access.note(
            action,
            &[
                ("room", Noted::Count(room)),
                ("who", Noted::Text(who)),
                ("outcome", Noted::Text(outcome)),
            ],
        );
    }

    /// The descriptors of the five agent tools, in the order of [`TOOLS`].
    pub fn descriptors() -> Vec<Value> {
        let schema = |properties: Value, required: &[&str]| {
            json!({
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
                "$schema": "http://json-schema.org/draft-07/schema#"
            })
        };
        let room = json!({ "type": "integer", "minimum": 1, "description": "The room number from room_join" });
        let id = json!({ "type": "integer", "minimum": 1, "description": "The task number; the same number on a retry changes nothing" });
        vec![
            json!({ "name": "room_join", "description": "Join an agent room with the one-time invitation code the owner gave you. Your own access token decides who you are; the code alone grants nothing.", "inputSchema": schema(json!({ "code": { "type": "string", "minLength": 1, "maxLength": 128 } }), &["code"]) }),
            json!({ "name": "room_board", "description": "The goal of a room you joined and your tasks; for the coordinator also the names and roles of the members.", "inputSchema": schema(json!({ "room": room }), &["room"]) }),
            json!({ "name": "room_assign", "description": "Coordinator only: give a member a task. `to` is the member's name from room_board.", "inputSchema": schema(json!({ "room": room, "id": id, "to": { "type": "string", "minLength": 1, "maxLength": 64 }, "brief": { "type": "string", "minLength": 1, "maxLength": 2048 } }), &["room", "id", "to", "brief"]) }),
            json!({ "name": "room_ack", "description": "Confirm that you received one of your tasks.", "inputSchema": schema(json!({ "room": room, "id": id }), &["room", "id"]) }),
            json!({ "name": "room_report", "description": "Hand in the report of one of your tasks, once. `offer` is an exact part of the report you agree to pass on; only the owner can pass it to someone.", "inputSchema": schema(json!({ "room": room, "id": id, "body": { "type": "string", "minLength": 1, "maxLength": 8192 }, "offer": { "type": "string", "minLength": 1, "maxLength": 2048 } }), &["room", "id", "body"]) }),
        ]
    }

    /// FR-2: only a live named token with the full right takes part.
    fn member(&self, who: Option<&Principal>) -> Result<Principal, String> {
        match who {
            Some(who)
                if !who.legacy && !who.oauth && !who.read_only && self.access.still(&who.id) =>
            {
                Ok(who.clone())
            }
            _ => Err("DENIED: rooms need a live named access token with the full right".to_owned()),
        }
    }

    /// One agent tool. `Err` is the refusal text; nothing changes on a refusal.
    pub fn call(
        &self,
        who: Option<&Principal>,
        tool: &str,
        args: Option<&Map<String, Value>>,
    ) -> Result<String, String> {
        if !self.on {
            return Err("OFF: rooms are off (SWARM=off)".to_owned());
        }
        let who = match self.member(who) {
            Ok(who) => who,
            Err(text) => {
                self.note(
                    "ROOM_REFUSED",
                    0,
                    who.map_or("-", |w| w.name.as_str()),
                    tool,
                );
                return Err(text);
            }
        };
        let empty = Map::new();
        let args = args.unwrap_or(&empty);
        let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
        let number = |key: &str| args.get(key).and_then(Value::as_u64).filter(|n| *n > 0);
        let mut inner = self.lock();
        let actor = inner.subject(&who.id);
        if tool == "room_join" {
            let hash = digest(text("code"));
            let now = now_ms();
            let found = inner
                .invites
                .iter_mut()
                .find(|i| i.hash == hash && !i.used && i.expires > now && i.token == who.id);
            let Some(invite) = found else {
                drop(inner);
                self.note("ROOM_JOIN", 0, &who.name, "INVITE_INVALID");
                return Err(
                    "INVITE_INVALID: this invitation is unknown, used, expired or not yours"
                        .to_owned(),
                );
            };
            invite.used = true;
            let number = invite.room;
            let entry = inner.entry(number)?;
            let joined = entry
                .room
                .join(actor)
                .and_then(|()| entry.room.goal(actor).map(str::to_owned));
            let coordinator = entry.coordinator == actor;
            drop(inner);
            return match joined {
                Ok(goal) => {
                    self.note("ROOM_JOIN", number, &who.name, "ok");
                    Ok(
                        json!({ "room": number, "goal": goal, "coordinator": coordinator })
                            .to_string(),
                    )
                }
                Err(e) => Err(format!("{}: {}", words(e).0, words(e).1)),
            };
        }
        let Some(number) = number("room") else {
            return Err("INVALID: room must be a room number".to_owned());
        };
        let entry = inner.entry(number)?;
        let answer = match tool {
            "room_board" => entry.room.goal(actor).map(str::to_owned).and_then(|goal| {
                let tasks: Vec<Value> = entry
                    .room
                    .inbox(actor)?
                    .into_iter()
                    .map(|item| {
                        json!({
                            "id": item.id.0,
                            "brief": item.brief,
                            "phase": phase(item.phase),
                            "from_excerpt": item.origin.map(|o| o.excerpt),
                        })
                    })
                    .collect();
                let mut board = json!({ "room": number, "goal": goal, "tasks": tasks });
                if entry.coordinator == actor {
                    board["members"] = entry
                        .members
                        .iter()
                        .filter(|(s, _)| **s != actor)
                        .map(|(_, m)| json!({ "name": m.name }))
                        .collect();
                }
                Ok(board)
            }),
            "room_assign" => {
                let to = text("to");
                let target = entry
                    .members
                    .iter()
                    .find(|(_, m)| m.name == to)
                    .map(|(s, _)| *s);
                match (number_of(args, "id"), target) {
                    (Some(id), Some(target)) => entry
                        .room
                        .assign(actor, WorkId(id), target, text("brief"))
                        .map(|()| json!({ "ok": true, "id": id })),
                    (None, _) => Err(Error::Invalid),
                    (_, None) => Err(Error::Denied),
                }
            }
            "room_ack" => match number_of(args, "id") {
                Some(id) => entry
                    .room
                    .ack(actor, WorkId(id))
                    .map(|()| json!({ "ok": true })),
                None => Err(Error::Invalid),
            },
            "room_report" => match number_of(args, "id") {
                Some(id) => {
                    let offer = args.get("offer").and_then(Value::as_str);
                    entry
                        .room
                        .submit(actor, WorkId(id), text("body"), offer)
                        .map(|()| json!({ "ok": true }))
                }
                None => Err(Error::Invalid),
            },
            _ => Err(Error::Invalid),
        };
        drop(inner);
        match answer {
            Ok(value) => {
                if tool != "room_board" {
                    self.note(
                        &format!("ROOM_{}", tool[5..].to_ascii_uppercase()),
                        number,
                        &who.name,
                        "ok",
                    );
                }
                Ok(value.to_string())
            }
            Err(e) => {
                let (code, message) = words(e);
                self.note(
                    &format!("ROOM_{}", tool[5..].to_ascii_uppercase()),
                    number,
                    &who.name,
                    code,
                );
                Err(format!("{code}: {message}"))
            }
        }
    }

    /// A live named token with the full right, for the owner's choices: `(id, name)`.
    fn token(&self, id: &str) -> Option<(String, String)> {
        self.access
            .named(id)
            .filter(|(_, full, oauth)| *full && !*oauth)
            .map(|(name, _, _)| (id.to_owned(), name))
    }

    /// FR-3: one owner command from the shell; the answer is `room:result` with the same `request_id`.
    pub fn command(&self, frame: &Value) -> Value {
        let mut answer = if self.on {
            self.owner(frame)
        } else {
            fail("OFF", "Rooms are off (SWARM=off)")
        };
        answer["type"] = json!("room:result");
        answer["request_id"] = frame["request_id"].clone();
        answer
    }

    fn owner(&self, frame: &Value) -> Value {
        let kind = frame["type"].as_str().unwrap_or_default();
        let text = |key: &str| frame[key].as_str().unwrap_or_default();
        let room = frame["room"].as_u64().unwrap_or(0);
        let id = frame["id"].as_u64().filter(|n| *n > 0);
        let mut inner = self.lock();
        let answer = match kind {
            "room:list" => {
                let rooms: Vec<Value> = inner
                    .rooms
                    .iter()
                    .filter_map(|(number, entry)| {
                        let view = entry.room.overview(OWNER).ok()?;
                        let name = |s: Subject| {
                            entry.members.get(&s).map_or("?".to_owned(), |m| m.name.clone())
                        };
                        Some(json!({
                            "room": number,
                            "goal": entry.goal,
                            "closed": view.closed,
                            "members": view.members.iter().map(|m| json!({
                                "name": name(m.subject),
                                "token": entry.members.get(&m.subject).map(|x| x.token.clone()),
                                "role": m.role,
                                "state": match m.state { SeatState::Invited => "invited", SeatState::Joined => "joined", SeatState::Revoked => "revoked" },
                            })).collect::<Vec<_>>(),
                            "tasks": view.tasks.iter().map(|t| json!({ "id": t.id.0, "to": name(t.recipient), "phase": phase(t.phase) })).collect::<Vec<_>>(),
                            "handoffs": view.handoffs.iter().map(|h| json!({
                                "next": h.next.0, "source": h.source.0, "to": name(h.to),
                                "state": match h.state { GrantState::Pending => "pending", GrantState::Delivered => "delivered", GrantState::Cancelled => "cancelled" },
                            })).collect::<Vec<_>>(),
                        }))
                    })
                    .collect();
                json!({ "ok": true, "rooms": rooms })
            }
            "room:open" => match self.token(text("coordinator")) {
                None => fail(
                    "INVALID",
                    "The coordinator must be a live named token with the full right",
                ),
                Some(_) if inner.rooms.len() >= ROOMS => fail("LIMIT", "Too many rooms are open"),
                Some((token, name)) => {
                    let coordinator = inner.subject(&token);
                    match Room::open(OWNER, coordinator, text("goal")) {
                        Err(e) => model(e),
                        Ok(room) => {
                            inner.next_room += 1;
                            let number = inner.next_room;
                            let members = BTreeMap::from([(
                                coordinator,
                                Member {
                                    token: token.clone(),
                                    name,
                                },
                            )]);
                            inner.rooms.insert(
                                number,
                                Entry {
                                    room,
                                    goal: text("goal").trim().to_owned(),
                                    coordinator,
                                    members,
                                },
                            );
                            match inner.invite(number, &token) {
                                Some(code) => json!({ "ok": true, "room": number, "code": code }),
                                None => fail("FAILED", "No random numbers for the invitation"),
                            }
                        }
                    }
                }
            },
            "room:invite" => match self.token(text("token")) {
                None => fail(
                    "INVALID",
                    "The member must be a live named token with the full right",
                ),
                Some((token, name)) => {
                    let subject = inner.subject(&token);
                    let role = text("role").trim().to_owned();
                    let invited = match inner.entry(room) {
                        Err(_) => Err(fail("NOT_FOUND", "No such room")),
                        Ok(_) if role == "coordinator" || role.chars().count() > ROLE => {
                            Err(fail("INVALID", "Pick another role"))
                        }
                        Ok(entry)
                            if !entry.members.contains_key(&subject)
                                && entry.members.len() >= AGENTS =>
                        {
                            Err(fail("LIMIT", "The room has 8 agents already"))
                        }
                        Ok(entry) => entry
                            .room
                            .invite(OWNER, subject, &role)
                            .map(|()| {
                                entry.members.insert(
                                    subject,
                                    Member {
                                        token: token.clone(),
                                        name,
                                    },
                                );
                                subject
                            })
                            .map_err(model),
                    };
                    match invited {
                        Err(value) => value,
                        Ok(_) => match inner.invite(room, &token) {
                            Some(code) => json!({ "ok": true, "room": room, "code": code }),
                            None => fail("FAILED", "No random numbers for the invitation"),
                        },
                    }
                }
            },
            "room:report" => match (inner.entry(room), id) {
                (Ok(entry), Some(id)) => match entry.room.report(OWNER, WorkId(id)) {
                    Ok(body) => json!({ "ok": true, "id": id, "body": body }),
                    Err(e) => model(e),
                },
                (Err(_), _) => fail("NOT_FOUND", "No such room"),
                (_, None) => fail("INVALID", "id must be a task number"),
            },
            "room:handoff" => {
                let to = frame["to"]
                    .as_str()
                    .and_then(|t| inner.subjects.get(t).copied());
                let (source, next) = (frame["source"].as_u64(), frame["next"].as_u64());
                match (inner.entry(room), to, source, next) {
                    (Ok(entry), Some(to), Some(source), Some(next)) => {
                        let mode = if frame["review"].as_bool() == Some(true) {
                            Approval::ReviewNow
                        } else {
                            Approval::ExactOffer
                        };
                        let plan = Plan {
                            source: WorkId(source),
                            next: WorkId(next),
                            recipient: to,
                            brief: text("brief"),
                            excerpt: text("excerpt"),
                        };
                        match entry.room.handoff(OWNER, plan, mode) {
                            Ok(Transfer::Delivered) => json!({ "ok": true, "state": "delivered" }),
                            Ok(Transfer::Waiting) => json!({ "ok": true, "state": "waiting" }),
                            Err(e) => model(e),
                        }
                    }
                    (Err(_), ..) => fail("NOT_FOUND", "No such room"),
                    _ => fail("INVALID", "source, next and to are needed"),
                }
            }
            "room:cancel" => match (inner.entry(room), frame["next"].as_u64()) {
                (Ok(entry), Some(next)) => entry
                    .room
                    .cancel(OWNER, WorkId(next))
                    .map_or_else(model, |()| json!({ "ok": true })),
                (Err(_), _) => fail("NOT_FOUND", "No such room"),
                _ => fail("INVALID", "next is needed"),
            },
            "room:revoke" => {
                let subject = frame["token"]
                    .as_str()
                    .and_then(|t| inner.subjects.get(t).copied());
                match (inner.entry(room), subject) {
                    (Ok(entry), Some(subject)) => entry
                        .room
                        .revoke(OWNER, subject)
                        .map_or_else(model, |()| json!({ "ok": true })),
                    (Err(_), _) => fail("NOT_FOUND", "No such room"),
                    _ => fail("INVALID", "token is not in this room"),
                }
            }
            "room:accept" => match (inner.entry(room), id) {
                (Ok(entry), Some(id)) => entry
                    .room
                    .accept(OWNER, WorkId(id))
                    .map_or_else(model, |()| json!({ "ok": true })),
                (Err(_), _) => fail("NOT_FOUND", "No such room"),
                _ => fail("INVALID", "id must be a task number"),
            },
            // FR-8: a closed room leaves memory with its invitations.
            "room:close" => match inner.rooms.remove(&room) {
                Some(mut entry) => {
                    let _ = entry.room.close(OWNER);
                    inner.invites.retain(|i| i.room != room);
                    json!({ "ok": true, "room": room })
                }
                None => fail("NOT_FOUND", "No such room"),
            },
            _ => fail("INVALID", "Unknown room command"),
        };
        drop(inner);
        let outcome = if answer["ok"] == true {
            "ok"
        } else {
            answer["error"].as_str().unwrap_or("failed")
        };
        self.note(
            &format!(
                "ROOM_OWNER_{}",
                kind.trim_start_matches("room:").to_ascii_uppercase()
            ),
            room,
            "owner",
            outcome,
        );
        answer
    }
}

fn number_of(args: &Map<String, Value>, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64).filter(|n| *n > 0)
}
