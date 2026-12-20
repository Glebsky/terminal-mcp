//! SPEC-021: rooms of agents over the named tokens (`SWARM=on`). The room itself is the model in
//! `mcp_terminal_core::swarm`; here live the identities, the invitations, the five agent tools and
//! the owner's commands on the control pipe. Second slice (SPEC-021-rooms-2 FR-3, FR-4): every
//! change is kept on disk through [`Store`] before it is answered, never the codes of invitations
//! or the secrets of tokens; a room leaves disk and memory when the owner closes or erases it, or
//! after seven days without events, found by the sweep of the server or at the next call.
use crate::access::{Access, Principal};
use crate::files::Noted;
use crate::room_store::Store;
use mcp_terminal_core::swarm::{
    Approval, Error, GrantSnapshot, GrantState, Item, Origin, Phase, Plan, Room, SeatSnapshot,
    SeatState, Snapshot, Subject, Transfer, WorkId, WorkSnapshot,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
/// SPEC-021-rooms-2 FR-4: a room without events for seven days is erased.
const IDLE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const ROLE: usize = 96;
/// SPEC-021-rooms-2 FR-3: what an answer carries when its change could not be kept on disk.
const UNSAVED: &str = "UNSAVED";

fn now_ms() -> u64 {
    // A test moves the clock of a server that runs by rewriting the file this names.
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var_os("MCP_ROOMS_NOW_FILE")
        .and_then(|path| std::fs::read_to_string(path).ok())
        .or_else(|| std::env::var("MCP_ROOMS_NOW_MS").ok())
        .and_then(|text| text.trim().parse().ok())
    {
        return ms;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// How often the server looks for rooms to erase while nobody calls it (FR-4).
fn sweep_every() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MCP_ROOMS_SWEEP_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
    {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 600 })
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

fn phase_of(word: &str) -> Option<Phase> {
    match word {
        "assigned" => Some(Phase::Assigned),
        "received" => Some(Phase::Received),
        "reported" => Some(Phase::Reported),
        "accepted" => Some(Phase::Accepted),
        _ => None,
    }
}

fn seat(state: SeatState) -> &'static str {
    match state {
        SeatState::Invited => "invited",
        SeatState::Joined => "joined",
        SeatState::Revoked => "revoked",
    }
}

fn seat_of(word: &str) -> Option<SeatState> {
    match word {
        "invited" => Some(SeatState::Invited),
        "joined" => Some(SeatState::Joined),
        "revoked" => Some(SeatState::Revoked),
        _ => None,
    }
}

fn grant(state: GrantState) -> &'static str {
    match state {
        GrantState::Pending => "pending",
        GrantState::Delivered => "delivered",
        GrantState::Cancelled => "cancelled",
    }
}

fn grant_of(word: &str) -> Option<GrantState> {
    match word {
        "pending" => Some(GrantState::Pending),
        "delivered" => Some(GrantState::Delivered),
        "cancelled" => Some(GrantState::Cancelled),
        _ => None,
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
    /// When the room last changed: seven days later it is erased (SPEC-021-rooms-2 FR-4).
    touched: u64,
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
    /// The latest room number given; numbers are never given twice, also across restarts.
    next_room: u64,
    next_subject: u64,
    invites: Vec<Invite>,
    /// Rooms due to be erased whose file would not go: told once, tried again at every sweep.
    stuck: BTreeSet<u64>,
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
    /// A one-time code for `token` in `room` (FR-4); only its hash is kept, and only in memory.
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

/// What is kept of a room on disk (SPEC-021-rooms-2 FR-3): the model, the members by token id and
/// name, and when it last changed. Never a code of an invitation, its hash or a secret of a token.
fn kept(number: u64, entry: &Entry) -> Value {
    let s = entry.room.snapshot();
    let members: Vec<Value> = entry
        .members
        .iter()
        .map(|(subject, m)| json!({ "subject": subject.0, "token": m.token, "name": m.name }))
        .collect();
    let seats: Vec<Value> = s
        .seats
        .iter()
        .map(|x| json!({ "subject": x.subject.0, "role": x.role, "state": seat(x.state) }))
        .collect();
    let work: Vec<Value> = s
        .work
        .iter()
        .map(|w| {
            json!({
                "id": w.item.id.0,
                "recipient": w.recipient.0,
                "brief": w.item.brief,
                "phase": phase(w.item.phase),
                "origin": w.item.origin.as_ref().map(|o| json!({
                    "source": o.source.0, "author": o.author.0, "excerpt": o.excerpt,
                })),
                "report": w.report.as_ref().map(|(body, offer)| json!({ "body": body, "offer": offer })),
            })
        })
        .collect();
    let grants: Vec<Value> = s
        .grants
        .iter()
        .map(|g| {
            json!({
                "next": g.next.0, "source": g.source.0, "recipient": g.recipient.0,
                "brief": g.brief, "excerpt": g.excerpt, "state": grant(g.state),
            })
        })
        .collect();
    json!({
        "version": 1,
        "room": number,
        "goal": entry.goal,
        "coordinator": entry.coordinator.0,
        "touched_ms": entry.touched,
        "members": members,
        "model": {
            "owner": s.owner.0,
            "coordinator": s.coordinator.0,
            "goal": s.goal,
            "closed": s.closed,
            "seats": seats,
            "work": work,
            "grants": grants,
        },
    })
}

/// A room as it was kept, or `None` for anything the model or this host would never have made.
fn unkept(v: &Value) -> Option<(u64, Entry)> {
    if v["version"] != 1 {
        return None;
    }
    let number = v["room"].as_u64().filter(|n| *n > 0)?;
    let subject = |x: &Value| x.as_u64().map(Subject);
    let text = |x: &Value| x.as_str().map(str::to_owned);
    let m = &v["model"];
    let seats = m["seats"]
        .as_array()?
        .iter()
        .map(|x| {
            Some(SeatSnapshot {
                subject: subject(&x["subject"])?,
                role: text(&x["role"])?,
                state: seat_of(x["state"].as_str()?)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let work = m["work"]
        .as_array()?
        .iter()
        .map(|w| {
            let origin = match &w["origin"] {
                Value::Null => None,
                o => Some(Origin {
                    source: WorkId(o["source"].as_u64()?),
                    author: subject(&o["author"])?,
                    excerpt: text(&o["excerpt"])?,
                }),
            };
            let report = match &w["report"] {
                Value::Null => None,
                r => Some((
                    text(&r["body"])?,
                    match &r["offer"] {
                        Value::Null => None,
                        o => Some(text(o)?),
                    },
                )),
            };
            Some(WorkSnapshot {
                recipient: subject(&w["recipient"])?,
                item: Item {
                    id: WorkId(w["id"].as_u64()?),
                    brief: text(&w["brief"])?,
                    phase: phase_of(w["phase"].as_str()?)?,
                    origin,
                },
                report,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let grants = m["grants"]
        .as_array()?
        .iter()
        .map(|g| {
            Some(GrantSnapshot {
                next: WorkId(g["next"].as_u64()?),
                source: WorkId(g["source"].as_u64()?),
                recipient: subject(&g["recipient"])?,
                brief: text(&g["brief"])?,
                excerpt: text(&g["excerpt"])?,
                state: grant_of(g["state"].as_str()?)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let room = Room::restore(Snapshot {
        owner: subject(&m["owner"]).filter(|owner| *owner == OWNER)?,
        coordinator: subject(&m["coordinator"])?,
        goal: text(&m["goal"])?,
        closed: m["closed"].as_bool()?,
        seats,
        work,
        grants,
    })
    .ok()?;
    let listed = v["members"].as_array()?;
    let members = listed
        .iter()
        .map(|x| {
            Some((
                subject(&x["subject"])?,
                Member {
                    token: text(&x["token"])?,
                    name: text(&x["name"])?,
                },
            ))
        })
        .collect::<Option<BTreeMap<_, _>>>()?;
    // Every seat is a member's and every member has a seat, once; the coordinator is the model's.
    let model = room.snapshot();
    let seated: BTreeSet<Subject> = model.seats.iter().map(|x| x.subject).collect();
    let coordinator = subject(&v["coordinator"])?;
    if coordinator != model.coordinator
        || members.len() != listed.len()
        || members.keys().copied().collect::<BTreeSet<_>>() != seated
    {
        return None;
    }
    Some((
        number,
        Entry {
            room,
            goal: text(&v["goal"])?,
            coordinator,
            members,
            touched: v["touched_ms"].as_u64()?,
        },
    ))
}

pub struct Rooms {
    on: bool,
    access: Arc<Access>,
    store: Box<dyn Store>,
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
    /// The rooms, with what an earlier run kept in `store` when they are on (FR-3); with
    /// `SWARM=off` nothing is read or written.
    pub fn open(access: Arc<Access>, on: bool, store: Box<dyn Store>) -> Self {
        let rooms = Self {
            on,
            access,
            store,
            inner: Mutex::new(Inner::default()),
        };
        if on {
            rooms.restore();
        }
        rooms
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

    /// FR-3: the rooms kept by an earlier run come back with their members and numbers; their
    /// invitations do not. A file that cannot be read is left where it is and told on stderr.
    fn restore(&self) {
        let loaded = self.store.load();
        let mut unreadable = loaded.unreadable;
        let mut inner = self.lock();
        inner.next_room = loaded.last_room;
        for (number, state) in &loaded.rooms {
            let Some((kept_as, entry)) = unkept(state).filter(|(n, _)| n == number) else {
                unreadable += 1;
                continue;
            };
            // One token is one subject in every room, and one subject is one token.
            let clash = entry.members.iter().any(|(subject, member)| {
                inner
                    .subjects
                    .get(&member.token)
                    .is_some_and(|s| s != subject)
                    || inner
                        .subjects
                        .iter()
                        .any(|(token, s)| s == subject && *token != member.token)
            });
            if clash {
                unreadable += 1;
                continue;
            }
            for (subject, member) in &entry.members {
                inner.subjects.insert(member.token.clone(), *subject);
                inner.next_subject = inner.next_subject.max(subject.0);
            }
            inner.next_room = inner.next_room.max(kept_as);
            inner.rooms.insert(kept_as, entry);
        }
        if unreadable > 0 {
            eprintln!(
                "[WARN] rooms: {unreadable} kept file(s) could not be read and were left as they are"
            );
        }
        self.sweep(&mut inner, now_ms());
    }

    /// FR-3: keeps room `number` as it is now; `false`, told in the audit, when it cannot be written.
    fn keep(&self, inner: &Inner, number: u64, who: &str) -> bool {
        let Some(entry) = inner.rooms.get(&number) else {
            return true;
        };
        if self.store.save(number, &kept(number, entry)).is_ok() {
            return true;
        }
        self.note("ROOM_SAVE_FAILED", number, who, "write");
        false
    }

    /// FR-4: erases from disk, then from memory, every room without events for seven days. A room
    /// whose file will not go stays as it is, told once in the audit, and is tried again later.
    fn sweep(&self, inner: &mut Inner, now: u64) {
        let due: Vec<u64> = inner
            .rooms
            .iter()
            .filter(|(_, entry)| now.saturating_sub(entry.touched) >= IDLE_MS)
            .map(|(number, _)| *number)
            .collect();
        for number in due {
            if self.store.remove(number).is_ok() {
                inner.rooms.remove(&number);
                inner.invites.retain(|i| i.room != number);
                inner.stuck.remove(&number);
                self.note("ROOM_EXPIRED", number, "-", "erased");
            } else if inner.stuck.insert(number) {
                self.note("ROOM_SAVE_FAILED", number, "-", "erase");
            }
        }
    }

    /// FR-4: the rooms erase themselves when their time is up, also while nobody calls the server.
    pub fn start_sweeper(self: &Arc<Self>) {
        if !self.on {
            return;
        }
        let rooms = Arc::clone(self);
        let every = sweep_every();
        let _ = std::thread::Builder::new()
            .name("rooms-sweep".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(every);
                    let mut inner = rooms.lock();
                    rooms.sweep(&mut inner, now_ms());
                }
            });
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
        let now = now_ms();
        self.sweep(&mut inner, now);
        let actor = inner.subject(&who.id);
        if tool == "room_join" {
            let hash = digest(text("code"));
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
            if joined.is_ok() {
                entry.touched = now;
            }
            // FR-3: the change is kept before it is answered.
            let saved = joined.is_err() || self.keep(&inner, number, &who.name);
            drop(inner);
            return match joined {
                Ok(goal) => {
                    self.note("ROOM_JOIN", number, &who.name, "ok");
                    let mut answer =
                        json!({ "room": number, "goal": goal, "coordinator": coordinator });
                    if !saved {
                        answer["warning"] = json!(UNSAVED);
                    }
                    Ok(answer.to_string())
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
        // FR-3: a change is kept before it is answered; reading the board changes nothing.
        let changed = answer.is_ok() && tool != "room_board";
        if changed && let Some(entry) = inner.rooms.get_mut(&number) {
            entry.touched = now;
        }
        let saved = !changed || self.keep(&inner, number, &who.name);
        drop(inner);
        match answer {
            Ok(mut value) => {
                if !saved {
                    value["warning"] = json!(UNSAVED);
                }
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
        let now = now_ms();
        self.sweep(&mut inner, now);
        let mut answer = match kind {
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
                                "state": seat(m.state),
                            })).collect::<Vec<_>>(),
                            "tasks": view.tasks.iter().map(|t| json!({ "id": t.id.0, "to": name(t.recipient), "phase": phase(t.phase) })).collect::<Vec<_>>(),
                            "handoffs": view.handoffs.iter().map(|h| json!({
                                "next": h.next.0, "source": h.source.0, "to": name(h.to),
                                "state": grant(h.state),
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
                                    touched: now,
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
            // FR-4: a closed or erased room leaves disk, then memory, with its invitations. When its
            // file will not go, nothing changes and the answer says so: memory stays what the disk is.
            "room:close" | "room:erase" => {
                if !inner.rooms.contains_key(&room) {
                    fail("NOT_FOUND", "No such room")
                } else if self.store.remove(room).is_err() {
                    self.note("ROOM_SAVE_FAILED", room, "owner", "erase");
                    fail(
                        UNSAVED,
                        "The state of the room could not be erased from disk; nothing changed",
                    )
                } else {
                    if let Some(mut entry) = inner.rooms.remove(&room) {
                        let _ = entry.room.close(OWNER);
                    }
                    inner.invites.retain(|i| i.room != room);
                    inner.stuck.remove(&room);
                    json!({ "ok": true, "room": room })
                }
            }
            _ => fail("INVALID", "Unknown room command"),
        };
        // FR-3: a change is kept before it is answered; the answer tells when it could not be.
        let changed = answer["ok"] == true
            && matches!(
                kind,
                "room:open"
                    | "room:invite"
                    | "room:handoff"
                    | "room:cancel"
                    | "room:revoke"
                    | "room:accept"
            );
        if changed {
            let number = answer["room"].as_u64().unwrap_or(room);
            if let Some(entry) = inner.rooms.get_mut(&number) {
                entry.touched = now;
            }
            let mut saved = self.keep(&inner, number, "owner");
            if kind == "room:open" && self.store.save_last(inner.next_room).is_err() {
                if saved {
                    self.note("ROOM_SAVE_FAILED", number, "owner", "write");
                }
                saved = false;
            }
            if !saved {
                answer["warning"] = json!(UNSAVED);
            }
        }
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
