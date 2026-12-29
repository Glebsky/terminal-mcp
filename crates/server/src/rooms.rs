//! SPEC-021: rooms of agents over the named and OAuth `mcp:full` tokens (`SWARM=on`). The room
//! itself is the model in `mcp_terminal_core::swarm`; here live the identities, the invitations,
//! the six agent tools and the owner's commands on the control pipe. Second slice
//! (SPEC-021-rooms-2 FR-1..FR-7, FR-11..FR-13, FR-16): role and coordinator invitations carry
//! ready-to-paste phrases and bind on the first valid `room_join`; OAuth `mcp:full` tokens take
//! part alongside named `full` tokens; every `room_*` answer and refusal ends with a `next:`
//! hint; `room_wait` parks without busy polling and wakes at once on events, revocation or close;
//! a seated token recovers its role card by room number without a code; every change is kept on
//! disk through [`Store`] before it is answered, never the codes of invitations or the secrets of
//! tokens.
use crate::access::{Access, Principal};
use crate::files::Noted;
use crate::room_store::Store;
use mcp_terminal_core::spend::Ledger;
use mcp_terminal_core::swarm::{
    Approval, Error, GrantSnapshot, GrantState, Item, Origin, Phase, Plan, Room, SeatSnapshot,
    SeatState, Snapshot, Subject, Transfer, WorkId, WorkSnapshot,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// The agent tools, listed only with `SWARM=on` (FR-5, FR-12).
pub const TOOLS: [&str; 8] = [
    "room_join",
    "room_board",
    "room_assign",
    "room_ack",
    "room_report",
    "room_wait",
    "room_say",
    "room_plan",
];
/// The owner is the shell on the control pipe, never a token (FR-3).
const OWNER: Subject = Subject(0);
/// Placeholder subject for a coordinator seat opened by phrase until the first valid `room_join`
/// claims it (SPEC-021-rooms-2 FR-13).
const UNBOUND_COORDINATOR: Subject = Subject(u64::MAX);
/// FR-7, FR-12: agents in one room, the coordinator included, and rooms at once.
const AGENTS: usize = 64;
const ROOMS: usize = 16;
/// FR-4, FR-1: an invitation lives ten minutes and is used once.
const INVITE_MS: u64 = 10 * 60 * 1000;
/// SPEC-021-rooms-3 FR-5: the codes of room:open live until the room closes, a day at most.
/// The personal room numbers of the chats on the owner key (SPEC-021-rooms-3 FR-8) lie far above any room number.
const PERSONAL_MIN: u64 = 1_000_000_000_000;
const PERSONAL_MAX: u64 = 9_000_000_000_000_000;
const OPEN_INVITE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// SPEC-021-rooms-2 FR-4: a room without events for seven days is erased.
const IDLE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// SPEC-021-rooms-2 FR-9: a holder that makes no call for five minutes loses its bookings.
const LEASE_IDLE_MS: u64 = 5 * 60 * 1000;
/// FR-9: bookings in one room, and paths in one `room_assign` (FR-8).
const LEASES_MOST: usize = 64;
const PATHS_MOST: usize = 16;

/// What the handler resolved of the arguments of `room_assign` before the room saw them: the
/// booked paths (FR-8) and the folder of the member (FR-17), each as the file layer spells it, or
/// why it is refused.
#[derive(Default)]
pub struct Resolved {
    pub paths: Option<Result<Vec<String>, String>>,
    pub folder: Option<Result<String, String>>,
}

/// Told when the seat of a token ends (FR-17), with the token.
type Released = Arc<dyn Fn(&str) + Send + Sync>;

/// FR-17: the folder `room_assign` asks for, resolved by the handler.
fn requested_folder(
    args: &Map<String, Value>,
    resolved: &Resolved,
) -> Result<Option<String>, Error> {
    match (args.get("folder"), &resolved.folder) {
        (None, _) => Ok(None),
        (Some(_), Some(Ok(folder))) => Ok(Some(folder.clone())),
        _ => Err(Error::Invalid),
    }
}
/// SPEC-021-rooms-2 FR-6, SPEC-021-rooms-3 FR-13: `room_wait` holds 45 s for its first empty pulse and longer ones after it
/// (see `wait_pulse`), and tells the chat to end its turn only after 30 minutes without an event on the clock.
const WAIT_MS: u64 = 45_000;

/// SPEC-026 FR-1: the wait of an agent by default, in seconds; it cannot be changed yet.
const WAIT_DEFAULT_SECS: u64 = WAIT_MS / 1000;
/// SPEC-026 FR-5: a plan has at most 12 steps, a step has a text of at most 300 signs.
const PLAN_MAX: usize = 12;
const STEP_TEXT_MAX: usize = 300;
/// SPEC-026 FR-8: a failed step goes back to an executor at most three times; then the owner decides.
const RETURNS_MAX: u32 = 3;

/// One step of the plan of a room: `state` is todo, doing, done or failed; `work` is the task it was handed out as.
#[derive(Clone)]
struct Step {
    n: u64,
    text: String,
    to: String,
    after: Vec<u64>,
    state: String,
    work: Option<u64>,
    /// How many times the step was handed out again after a failure.
    returns: u32,
}

/// The steps the coordinator wrote; `None` when there are none, too many, or one of them is wrong.
fn parse_plan(rows: &[Value]) -> Option<Vec<Step>> {
    if rows.is_empty() || rows.len() > PLAN_MAX {
        return None;
    }
    let mut steps = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let n = i as u64 + 1;
        let text = row.get("text").and_then(Value::as_str)?.trim().to_owned();
        let to = row
            .get("to")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if text.is_empty() || text.chars().count() > STEP_TEXT_MAX || to.chars().count() > 64 {
            return None;
        }
        let mut after: Vec<u64> = Vec::new();
        for a in row
            .get("after")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let a = a.as_u64()?;
            if a == 0 || a >= n {
                return None;
            }
            if !after.contains(&a) {
                after.push(a);
            }
        }
        steps.push(Step {
            n,
            text,
            to,
            after,
            state: "todo".to_owned(),
            work: None,
            returns: 0,
        });
    }
    Some(steps)
}
/// SPEC-026 FR-2: a role is a name and a system prompt; the owner adds at most 20 of his own.
const ROLE_PROMPT_MAX: usize = 4000;
const ROLE_NAME_MAX: usize = 40;
const ROLES_MAX: usize = 20;
const BUILTIN_ROLES: [(&str, &str); 4] = [
    (
        "coordinator",
        "Ты координатор комнаты: разбивай задачу владельца на шаги, выдавай их участникам, читай причины неудач и возвращай или правь задания.",
    ),
    (
        "executor",
        "Ты исполнитель: делай выданное задание в своей папке и сдавай отчёт со статусом done или failed и причиной.",
    ),
    (
        "tester",
        "Ты тестер: проверяй чужую работу по критериям задания, ничего не чини сам, сообщай, что не прошло и почему.",
    ),
    (
        "reviewer",
        "Ты ревьюер: читай изменения, ищи ошибки и нарушения критериев, пиши короткое заключение.",
    ),
];

/// The roles of a room for the owner: the four of the server first, then his own.
fn roles_json(custom: &BTreeMap<String, String>) -> Vec<Value> {
    BUILTIN_ROLES
        .iter()
        .map(|(n, p)| json!({ "name": n, "prompt": p, "builtin": true }))
        .chain(
            custom
                .iter()
                .map(|(n, p)| json!({ "name": n, "prompt": p, "builtin": false })),
        )
        .collect()
}
const PARK_IDLE_MS: u64 = 30 * 60 * 1000;
const ROLE: usize = 96;
const CLOSED_HISTORY: usize = 256;
/// SPEC-021-rooms-2 FR-3: what an answer carries when its change could not be kept on disk.
const UNSAVED: &str = "UNSAVED";
const INVITE_REFUSAL: &str =
    "INVITE_INVALID: this invitation is unknown, used, expired or not yours";

const NEXT_OFF: &str = "next: режим роя выключен (SWARM=off), остановись";
const NEXT_INVITE: &str = "next: получить у владельца действующий код приглашения для room_join";
/// SPEC-021-rooms-3 FR-7: a connection that can never sit in a room is told so, not that the code is bad. It says
/// nothing about any code, so it opens no way to tell good codes from bad ones.
const TOKEN_REFUSAL: &str = "TOKEN_NOT_ALLOWED: this connection uses the owner key or a read-only token, which cannot sit in a room; the code is not the problem";
const NEXT_TOKEN: &str = "next: попросить владельца создать именной токен с полным доступом (Токены…) и подключиться им, остановись";
const NEXT_DENIED: &str = "next: доступ к комнате запрещён, остановись";
const NEXT_CLOSED: &str = "next: комната закрыта, остановись";
const NEXT_KEEPALIVE: &str = "next: новых событий пока нет, продолжить ожидание через room_wait";
const NEXT_PARK_LIMIT: &str = "next: долго нет событий, завершить ход";
/// SPEC-021-rooms-4 FR-10: a coordinator with no task yet waits for the task of the human, written in its own chat.
const NEXT_COORD_IDLE: &str = "next: если задачи от человека у тебя ещё нет, скажи ему в этом чате, что ты в комнате и ждёшь его задачу, и заверши ход (участники ждут сами); если задача уже есть (в твоей фразе или в чате), прочитай room_board, раздай её участникам через room_assign и жди событий через room_wait";

/// SPEC-021-rooms-4 FR-9: the name of a room whose owner left the goal empty.
fn room_name(number: u64, lang: &str) -> String {
    match lang {
        "en" => format!("Room {number}"),
        "uk" => format!("Кімната {number}"),
        _ => format!("Комната {number}"),
    }
}
/// SPEC-021-rooms-4 FR-16: the line that comes with a word of the owner.
const NEXT_OWNER_MSG: &str = "next: владелец написал тебе (messages): выполни это или ответь ему через room_say, затем продолжай ждать через room_wait";
const NEXT_CHECK: &str = "next: проверить аргументы или состояние комнаты через room_board";

fn with_next(body: &str, next: &str) -> String {
    format!("{body}\n{next}")
}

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

/// How long one `room_wait` holds before returning `keepalive` (FR-6).
fn wait_window() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MCP_ROOMS_WAIT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
    {
        return Duration::from_millis(ms);
    }
    Duration::from_millis(WAIT_MS)
}

/// How long the ``count``-th empty pulse of ``room_wait`` in a row holds (SPEC-021-rooms-3 FR-13): the first is the base
/// (45 s), then 2x, 4x and 16/3x of it (45, 90, 180, 240 s). A chat that is only waiting costs no turns of its model.
fn wait_pulse(count: u32) -> Duration {
    let thirds = [3u32, 6, 12, 16][count.min(3) as usize];
    wait_window() * thirds / 3
}

/// Idle time on the clock after which ``room_wait`` answers ``park_limit`` (SPEC-021-rooms-3 FR-13).
fn park_idle() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MCP_ROOMS_PARK_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
    {
        return Duration::from_millis(ms);
    }
    Duration::from_millis(PARK_IDLE_MS)
}

fn digest(code: &str) -> String {
    Sha256::digest(code.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn minutes_left(now: u64, expires: u64) -> u64 {
    expires.saturating_sub(now).div_ceil(60_000)
}

/// SPEC-021-rooms-2 FR-2, FR-13: a self-contained pasteable phrase for a chat in the shell's UI
/// language (`en`, `uk`, `ru`, SPEC-001; default `ru`). Never receives the room goal or a task
/// brief, so neither can ever enter the phrase.
fn phrase_for(code: &str, role: &str, lang: &str) -> String {
    let tag = lang.trim().to_ascii_lowercase();
    let is_coord = role == "coordinator";
    if tag.starts_with("en") {
        if is_coord {
            format!(
                "Join the agent room as the coordinator: call room_join right now with code {code} (add after a space your service and model, like: ClickUp (Sonnet 5.5)). Then follow the next: line on every step: tell the human in this chat that you are in the room and wait for their task; when it comes, split it between the members with room_assign and call room_wait until it answers CLOSED. If a task shows result: failed on the board, read its reason: fix the task and give it again under a new number, or tell the owner what is in the way."
            )
        } else {
            format!(
                "Join the agent room for role \"{role}\": call room_join right now with code {code} (add after a space your service and model, like: ClickUp (Sonnet 5.5)). Then follow the next: line on every step and call room_wait until it answers CLOSED, without asking the human unnecessarily."
            )
        }
    } else if tag.starts_with("uk") {
        if is_coord {
            format!(
                "Увійди до кімнати агентів як координатор: одразу виклич room_join з кодом {code} (допиши через пробіл свій сервіс і модель, наприклад: ClickUp (Sonnet 5.5)). Далі на кожному кроці дотримуйся рядка next: скажи людині в цьому чаті, що ти в кімнаті, і чекай її задачу; отримавши, роздай частини учасникам через room_assign і викликай room_wait до відповіді CLOSED."
            )
        } else {
            format!(
                "Увійди до кімнати агентів на роль «{role}»: одразу виклич room_join з кодом {code} (допиши через пробіл свій сервіс і модель, наприклад: ClickUp (Sonnet 5.5)). Далі на кожному кроці дотримуйся рядка next: і викликай room_wait до відповіді CLOSED, не звертаючись до людини без потреби."
            )
        }
    } else if is_coord {
        format!(
            "Войди в комнату агентов как координатор: сразу вызови room_join с кодом {code} (допиши через пробел свой сервис и модель, например: ClickUp (Sonnet 5.5)). Дальше на каждом шаге следуй строке next: скажи человеку в этом чате, что ты в комнате, и жди его задачу; получив её, раздай части участникам через room_assign и вызывай room_wait до ответа CLOSED. Если у задачи в доске result: failed, прочитай reason: исправь задание и выдай его заново новым номером, или объясни владельцу, что мешает."
        )
    } else {
        format!(
            "Войди в комнату агентов на роль «{role}»: сразу вызови room_join с кодом {code} (допиши через пробел свой сервис и модель, например: ClickUp (Sonnet 5.5)). Дальше на каждом шаге следуй строке next: и вызывай room_wait до ответа CLOSED, не обращаясь к человеку без нужды."
        )
    }
}

/// The phrase for every member of a room: one shared code, the seat is the next free role (SPEC-021-rooms-3 FR-1).
/// Never receives the room goal.
/// SPEC-021-rooms-3 FR-10: the words a code is made of. A code is typed by a human, read aloud and pasted into a
/// chat, so it is two plain words and four digits: `amber-fox-4821`. The MCP is guarded by the key already.
const CODE_ADJECTIVES: &[&str] = &[
    "amber", "bold", "brave", "bright", "calm", "clever", "cosmic", "crisp", "dusty", "eager",
    "fancy", "fast", "fresh", "gentle", "giant", "golden", "happy", "humble", "icy", "jolly",
    "keen", "kind", "lively", "lucky", "lunar", "mellow", "merry", "mighty", "misty", "noble",
    "odd", "plain", "polar", "proud", "quick", "quiet", "rapid", "rusty", "shiny", "silent",
    "silver", "smart", "snowy", "solar", "steady", "sunny", "swift", "tidy", "tiny", "vivid",
    "warm", "wild", "wise", "witty", "young", "zesty", "arctic", "cedar", "coral", "ivory",
    "olive", "pearl", "scarlet", "stormy",
];
const CODE_ANIMALS: &[&str] = &[
    "fox", "otter", "owl", "wolf", "bear", "hawk", "lynx", "seal", "crane", "heron", "falcon",
    "badger", "beaver", "bison", "camel", "cobra", "dolphin", "eagle", "ferret", "gecko", "gopher",
    "hare", "ibis", "jaguar", "koala", "lemur", "lion", "lizard", "moose", "newt", "ocelot",
    "orca", "panda", "parrot", "pelican", "puffin", "quail", "rabbit", "raven", "robin", "salmon",
    "shark", "sparrow", "squid", "stork", "swan", "tiger", "toucan", "turtle", "walrus", "weasel",
    "whale", "wombat", "yak", "zebra", "mole", "mouse", "llama", "finch", "goose", "horse", "moth",
    "panther", "viper",
];

fn readable_code(random: [u8; 4]) -> String {
    let digits = u16::from_le_bytes([random[2], random[3]]) % 10_000;
    format!(
        "{}-{}-{digits:04}",
        CODE_ADJECTIVES[usize::from(random[0]) % CODE_ADJECTIVES.len()],
        CODE_ANIMALS[usize::from(random[1]) % CODE_ANIMALS.len()],
    )
}

/// SPEC-021-rooms-3 FR-10, FR-11: what a chat passes as `code` is the code, typed in any case with spaces around it,
/// and after a space the name of the service the chat works in. Returns the code and the rest.
fn split_code(raw: &str) -> (String, String) {
    let mut parts = raw.split_whitespace();
    let code = parts.next().unwrap_or_default().to_lowercase();
    (code, parts.collect::<Vec<_>>().join(" "))
}

/// The name a chat gave itself, the service and the model (`ClickUp (Sonnet 5.5)`): letters, digits, spaces, `-._()`, at most 40 signs; `Чат` when nothing is left.
fn sanitize_label(raw: &str) -> String {
    let kept: String = raw
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '.' | '_' | '(' | ')'))
        .collect();
    let name: String = kept
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(40)
        .collect();
    let name = name.trim().to_owned();
    if name.is_empty() {
        "Чат".to_owned()
    } else {
        name
    }
}

/// The same name twice in one room is told apart by a number: `ClickUp`, `ClickUp 2`.
fn unique_name<'a>(taken: impl Iterator<Item = &'a str>, base: &str) -> String {
    let taken: Vec<&str> = taken.collect();
    if !taken.contains(&base) {
        return base.to_owned();
    }
    (2u32..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| !taken.contains(&candidate.as_str()))
        .expect("numbers do not run out")
}

/// The id under which a seat of a chat on the owner key is kept: the hash of its handle.
fn handle_subject(raw: &str) -> String {
    format!("h:{}", &digest(raw)[..40])
}

/// The card of an answer speaks of the personal number of a chat on the owner key, not of the room.
fn personalize(text: &str, personal: u64) -> String {
    let Some(at) = text.find("\"room\":") else {
        return text.to_owned();
    };
    let start = at + "\"room\":".len();
    let digits = text[start..].bytes().take_while(u8::is_ascii_digit).count();
    format!("{}{personal}{}", &text[..start], &text[start + digits..])
}

fn member_label(lang: &str) -> &'static str {
    match lang {
        "ru" => "Участник",
        "uk" => "Учасник",
        _ => "Member",
    }
}

fn members_phrase(code: &str, lang: &str) -> String {
    let tag = lang.trim().to_ascii_lowercase();
    if tag.starts_with("en") {
        format!(
            "Join the agent room as a member: call room_join right now with code {code} (add after a space your service and model, like: ClickUp (Sonnet 5.5)); the server gives you the next free role. Then follow the next: line on every step and call room_wait until it answers CLOSED, without asking the human unnecessarily."
        )
    } else if tag.starts_with("uk") {
        format!(
            "Увійди до кімнати агентів учасником: одразу виклич room_join з кодом {code} (допиши через пробіл свій сервіс і модель, наприклад: ClickUp (Sonnet 5.5)); вільну роль сервер призначить сам. Далі на кожному кроці дотримуйся рядка next: і викликай room_wait до відповіді CLOSED, не звертаючись до людини без потреби."
        )
    } else {
        format!(
            "Войди в комнату агентов участником: сразу вызови room_join с кодом {code} (допиши через пробел свой сервис и модель, например: ClickUp (Sonnet 5.5)); свободную роль сервер назначит сам. Дальше на каждом шаге следуй строке next: и вызывай room_wait до ответа CLOSED, не обращаясь к человеку без нужды."
        )
    }
}

fn words(error: Error) -> (&'static str, &'static str) {
    match error {
        Error::Denied => ("DENIED", "Not allowed in this room"),
        Error::Closed => ("CLOSED", "The room is closed"),
        Error::Invalid => ("INVALID", "Empty or too long text, or a wrong value"),
        Error::Conflict => ("CONFLICT", "This id already holds something else"),
        Error::NotReady => ("NOT_READY", "Nothing to act on yet"),
        Error::Limit => ("LIMIT", "The room is full"),
        Error::Cycle => ("CYCLE", "These tasks wait for each other"),
    }
}

fn refusal_next(error: Error, entry_next: Option<&str>) -> &'static str {
    let _ = entry_next;
    match error {
        Error::Denied => NEXT_DENIED,
        Error::Closed => NEXT_CLOSED,
        Error::Invalid | Error::Conflict | Error::NotReady | Error::Limit | Error::Cycle => {
            NEXT_CHECK
        }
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

/// SPEC-021-rooms-4 FR-17: one line of the feed. The text is a brief, a report or a line somebody wrote; the owner may
/// read all of it, and nobody else ever sees the feed.
struct FeedItem {
    n: u64,
    at: u64,
    kind: &'static str,
    from: String,
    to: String,
    task: u64,
    text: String,
}
/// SPEC-021-rooms-4 FR-16: a line of the owner for one member, handed over once in `room_wait`.
struct OwnerMsg {
    to: Subject,
    text: String,
    n: u64,
    heard: bool,
}
const FEED_MAX: usize = 500;
/// The last lines of the feed that a restart keeps (rooms-4 FR-27).
const FEED_SAVED: usize = 200;
const SAY_MAX: usize = 2048;

struct Member {
    token: String,
    name: String,
    /// Stable number of the member in its room, shown as `m<id>` (SPEC-021-rooms-2 FR-15).
    id: u64,
}

/// A path booked for the holder of a task (SPEC-021-rooms-2 FR-8): a file or a folder, spelled as
/// `lease_key` makes it, and the token that holds it.
#[derive(Clone)]
struct Lease {
    path: String,
    holder: String,
    work: u64,
}

fn lease_key(path: &str) -> String {
    path.replace("/", "\\")
        .trim_end_matches("\\")
        .to_lowercase()
}

/// Two keys overlap when they are the same path or one is inside the other.
fn overlaps(a: &str, b: &str) -> bool {
    a == b || a.starts_with(&format!("{b}\\")) || b.starts_with(&format!("{a}\\"))
}

struct Entry {
    room: Room,
    goal: String,
    coordinator: Subject,
    members: BTreeMap<Subject, Member>,
    /// When the room last changed: seven days later it is erased (SPEC-021-rooms-2 FR-4).
    touched: u64,
    /// Monotonic event number of this room, kept on disk (SPEC-021-rooms-2 FR-3, FR-6).
    seq: u64,
    /// Latest event number directed to each member.
    member_events: BTreeMap<Subject, u64>,
    /// Latest event number already delivered to each member by `room_wait`.
    seen_seq: BTreeMap<Subject, u64>,
    /// Consecutive empty `room_wait` timeouts per member (in memory only).
    empty_waits: BTreeMap<Subject, (u32, std::time::Instant)>,
    /// The number the next member of this room gets; numbers are never reused.
    next_member: u64,
    /// Paths booked for the holders of tasks (FR-8); kept on disk.
    leases: Vec<Lease>,
    /// The booked paths of each task, so that a holder that comes back gets them again.
    task_paths: BTreeMap<u64, Vec<String>>,
    /// Tasks whose holder was away for five minutes (FR-9); kept on disk.
    stalled: BTreeSet<u64>,
    /// When each holder last called, in memory only: a restart gives every holder five minutes.
    last_call: BTreeMap<String, u64>,
    /// The folder each token works in while it is a member (FR-17); kept on disk.
    folders: BTreeMap<String, String>,
    /// SPEC-026 FR-1: the wait of each token in seconds; empty means the default; kept on disk.
    waits: BTreeMap<String, u64>,
    /// SPEC-026 FR-2: the roles the owner added, name to system prompt; kept on disk.
    roles: BTreeMap<String, String>,
    /// SPEC-026 FR-4: the role the owner gave to the seat of a token instead of the one of its invitation; kept on disk.
    seat_roles: BTreeMap<String, String>,
    /// SPEC-026 FR-5: the plan of the room, written by the coordinator; kept on disk.
    plan: Vec<Step>,
    /// The working directory of each such token, shared by all its calls; in memory only.
    scopes: BTreeMap<String, Arc<Mutex<String>>>,
    /// FR-18: tasks with `after` that the model does not know yet; kept on disk.
    pending: BTreeMap<u64, Pending>,
    /// SPEC-021-rooms-4 FR-1: the commands of the owner that check every report; kept on disk.
    checks: Vec<String>,
    /// SPEC-021-rooms-4 FR-19: a task whose check passed is accepted by the server itself; kept on disk.
    auto_accept: bool,
    /// SPEC-021-rooms-4 FR-17: the feed of the room for the owner, newest last; in memory only.
    feed: Vec<FeedItem>,
    /// The number of the last line of the feed.
    feed_seq: u64,
    results: BTreeMap<u64, String>,
    /// SPEC-021-rooms-4 FR-26: why a task was reported as failed, at most 300 signs; the coordinator reads only this.
    reasons: BTreeMap<u64, String>,
    /// SPEC-021-rooms-4 FR-16: the lines the owner wrote to members and they have not heard yet; in memory only.
    owner_msgs: Vec<OwnerMsg>,
    /// The state of the check of each reported task: running, passed, failed or not_run; kept on disk.
    check_state: BTreeMap<u64, String>,
    /// SPEC-022 FR-3: what the subagents of the room spent and the limits of the owner; kept on disk.
    spend: Ledger,
    /// SPEC-022 FR-4: the owner allowed the advisor (agent_consult) for this room; kept on disk.
    advisor: bool,
    /// SPEC-022 FR-5: the grants of workers, proposed and given; kept on disk, gone with the room.
    grants: mcp_terminal_core::grant::Grants,
}

/// A task given with `after`: it goes to the model, and its text to the holder, when the tasks it
/// waits for are accepted; `blocked` when one of them is lost with its holder (FR-18).
#[derive(Clone)]
struct Pending {
    to: u64,
    brief: String,
    after: Vec<u64>,
    blocked: bool,
    /// The booking keys and the folder the task takes when it starts (rooms-4 FR-8).
    keys: Vec<String>,
    folder: Option<String>,
}

impl Entry {
    /// FR-18: `room_assign` with `after`: the task waits, or starts at once when everything before it
    /// is accepted. Its paths and folder are booked when it starts (SPEC-021-rooms-4 FR-8).
    fn defer(
        &mut self,
        actor: Subject,
        args: &Map<String, Value>,
        resolved: &Resolved,
        all: &[(u64, Lease)],
        number: u64,
    ) -> Result<Value, Error> {
        if actor != self.coordinator {
            return Err(Error::Denied);
        }
        let id = number_of(args, "id").ok_or(Error::Invalid)?;
        let target =
            self.resolve_member(args.get("to").and_then(Value::as_str).unwrap_or_default())?;
        let brief = args
            .get("brief")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if brief.is_empty() {
            return Err(Error::Invalid);
        }
        let list = args
            .get("after")
            .and_then(Value::as_array)
            .ok_or(Error::Invalid)?;
        if list.len() > 8 {
            return Err(Error::Invalid);
        }
        let after: Vec<u64> = list.iter().filter_map(Value::as_u64).collect();
        if after.len() != list.len() {
            return Err(Error::Invalid);
        }
        let known = self
            .room
            .snapshot()
            .work
            .iter()
            .any(|w| w.item.id == WorkId(id));
        if known || self.pending.contains_key(&id) {
            return Err(Error::Conflict);
        }
        if self.reaches(&after, id) {
            return Err(Error::Cycle);
        }
        // Its own predecessors hold the paths until they are accepted: that is no clash.
        let free: Vec<(u64, Lease)> = all
            .iter()
            .filter(|(room, l)| !(*room == number && after.contains(&l.work)))
            .cloned()
            .collect();
        let keys = self.booking(id, args, &resolved.paths, &free)?;
        let folder = requested_folder(args, resolved)?;
        self.pending.insert(
            id,
            Pending {
                to: target.0,
                brief: brief.to_owned(),
                after,
                blocked: false,
                keys,
                folder,
            },
        );
        self.settle();
        let state = if self.pending.contains_key(&id) {
            "waiting"
        } else {
            "assigned"
        };
        Ok(json!({ "ok": true, "id": id, "state": state }))
    }
    /// Whether `goal` is among `from` or what they wait for, step by step.
    fn reaches(&self, from: &[u64], goal: u64) -> bool {
        let mut seen = BTreeSet::new();
        let mut stack = from.to_vec();
        while let Some(id) = stack.pop() {
            if id == goal {
                return true;
            }
            if seen.insert(id)
                && let Some(p) = self.pending.get(&id)
            {
                stack.extend(p.after.iter().copied());
            }
        }
        false
    }
    /// FR-18: gives the model every waiting task whose predecessors are accepted, and blocks every
    /// waiting task one of whose predecessors is lost with its holder or blocked itself.
    fn settle(&mut self) -> bool {
        let mut changed = false;
        loop {
            let work = self.room.snapshot().work;
            let accepted: BTreeSet<u64> = work
                .iter()
                .filter(|w| w.item.phase == Phase::Accepted)
                .map(|w| w.item.id.0)
                .collect();
            let lost: BTreeSet<u64> = work
                .iter()
                .filter(|w| {
                    w.item.phase != Phase::Accepted
                        && self.room.seat_state(w.recipient) == Some(SeatState::Revoked)
                })
                .map(|w| w.item.id.0)
                .collect();
            let stuck: BTreeSet<u64> = self
                .pending
                .iter()
                .filter(|(_, p)| p.blocked)
                .map(|(id, _)| *id)
                .collect();
            let mut step = None;
            for (id, p) in &self.pending {
                if p.blocked {
                    continue;
                }
                if p.after
                    .iter()
                    .any(|d| lost.contains(d) || stuck.contains(d))
                {
                    step = Some((*id, false));
                    break;
                }
                if p.after.iter().all(|d| accepted.contains(d)) && self.free_for(*id, &p.keys) {
                    step = Some((*id, true));
                    break;
                }
            }
            let Some((id, release)) = step else {
                return changed;
            };
            changed = true;
            if release {
                if let Some(p) = self.pending.remove(&id) {
                    let target = Subject(p.to);
                    if self
                        .room
                        .assign(self.coordinator, WorkId(id), target, &p.brief)
                        .is_ok()
                    {
                        let holder = self
                            .members
                            .get(&target)
                            .map(|m| m.token.clone())
                            .unwrap_or_default();
                        self.book(id, &holder, p.keys.clone(), now_ms());
                        if let Some(folder) = p.folder.clone() {
                            self.scopes.remove(&holder);
                            self.folders.insert(holder, folder);
                        }
                        self.bump_event(target);
                    } else {
                        self.pending.insert(id, Pending { blocked: true, ..p });
                    }
                }
            } else if let Some(p) = self.pending.get_mut(&id) {
                p.blocked = true;
            }
        }
    }
    /// Whether no other task of this room holds a path the task `id` wants.
    fn free_for(&self, id: u64, keys: &[String]) -> bool {
        !self
            .leases
            .iter()
            .any(|l| l.work != id && keys.iter().any(|k| overlaps(k, &l.path)))
    }
    /// FR-9: the booking of a task ends when its report is handed in.
    fn release_work(&mut self, work: u64) {
        self.leases.retain(|l| l.work != work);
    }
    /// FR-9: the bookings of a token end when it is revoked.
    fn release_holder(&mut self, token: &str) {
        self.leases.retain(|l| l.holder != token);
        self.folders.remove(token);
        self.scopes.remove(token);
    }
    /// FR-9: the bookings of every holder that made no call for five minutes end and their tasks
    /// are stalled, so that their work is not counted.
    fn expire_leases(&mut self, now: u64) -> bool {
        let idle: BTreeSet<String> = self
            .leases
            .iter()
            .map(|l| l.holder.clone())
            .filter(|h| {
                now.saturating_sub(self.last_call.get(h).copied().unwrap_or(now)) >= LEASE_IDLE_MS
            })
            .collect();
        if idle.is_empty() {
            return false;
        }
        for l in self.leases.iter().filter(|l| idle.contains(&l.holder)) {
            self.stalled.insert(l.work);
        }
        self.leases.retain(|l| !idle.contains(&l.holder));
        true
    }
    /// FR-8: the keys a `room_assign` books, or why it cannot. `all` is every booking of every room.
    fn booking(
        &self,
        id: u64,
        args: &Map<String, Value>,
        paths: &Option<Result<Vec<String>, String>>,
        all: &[(u64, Lease)],
    ) -> Result<Vec<String>, Error> {
        let Some(asked) = args.get("paths") else {
            return Ok(Vec::new());
        };
        if self.task_paths.contains_key(&id) {
            return Ok(Vec::new());
        }
        let list = asked.as_array().ok_or(Error::Invalid)?;
        if list.len() > PATHS_MOST {
            return Err(Error::Invalid);
        }
        if list.is_empty() {
            return Ok(Vec::new());
        }
        let Some(Ok(resolved)) = paths else {
            return Err(Error::Invalid);
        };
        if resolved.len() != list.len() {
            return Err(Error::Invalid);
        }
        let keys: Vec<String> = resolved.iter().map(|p| lease_key(p)).collect();
        if keys
            .iter()
            .any(|k| all.iter().any(|(_, l)| overlaps(k, &l.path)))
        {
            return Err(Error::Conflict);
        }
        if self.leases.len() + keys.len() > LEASES_MOST {
            return Err(Error::Limit);
        }
        Ok(keys)
    }
    fn book(&mut self, id: u64, holder: &str, keys: Vec<String>, now: u64) {
        if keys.is_empty() {
            return;
        }
        for path in &keys {
            self.leases.push(Lease {
                path: path.clone(),
                holder: holder.to_owned(),
                work: id,
            });
        }
        self.task_paths.insert(id, keys);
        self.last_call.insert(holder.to_owned(), now);
    }
    /// FR-9: the holder of a stalled task is back with `room_ack`: it gets its paths again when
    /// nobody holds them, or `CONFLICT`. `Ok(true)` when a stall ended.
    fn come_back(
        &mut self,
        actor: Subject,
        id: u64,
        all: &[(u64, Lease)],
        now: u64,
    ) -> Result<bool, Error> {
        if !self.stalled.contains(&id) {
            return Ok(false);
        }
        let work = self
            .room
            .snapshot()
            .work
            .into_iter()
            .find(|w| w.item.id == WorkId(id));
        let Some(work) = work.filter(|w| w.recipient == actor) else {
            return Ok(false);
        };
        let holder = self
            .members
            .get(&actor)
            .map(|m| m.token.clone())
            .unwrap_or_default();
        if matches!(work.item.phase, Phase::Assigned | Phase::Received) {
            let keys = self.task_paths.get(&id).cloned().unwrap_or_default();
            if keys
                .iter()
                .any(|k| all.iter().any(|(_, l)| overlaps(k, &l.path)))
            {
                return Err(Error::Conflict);
            }
            for path in keys {
                self.leases.push(Lease {
                    path,
                    holder: holder.clone(),
                    work: id,
                });
            }
        }
        self.stalled.remove(&id);
        self.last_call.insert(holder, now);
        Ok(true)
    }
    fn take_member_id(&mut self) -> u64 {
        let id = self.next_member;
        self.next_member += 1;
        id
    }
    /// SPEC-021-rooms-2 FR-15: who `to` names. A member id (`m3`) always wins; otherwise a name
    /// names the one live member that bears it, and two live bearers are `CONFLICT`.
    fn resolve_member(&self, to: &str) -> Result<Subject, Error> {
        if let Some(number) = to.strip_prefix('m').and_then(|n| n.parse::<u64>().ok())
            && let Some((subject, _)) = self.members.iter().find(|(_, m)| m.id == number)
        {
            return Ok(*subject);
        }
        let live = |s: &Subject| {
            self.room
                .seat_state(*s)
                .is_some_and(|state| state != SeatState::Revoked)
        };
        let named: Vec<Subject> = self
            .members
            .iter()
            .filter(|(s, m)| m.name == to && live(s))
            .map(|(s, _)| *s)
            .collect();
        match named.as_slice() {
            [one] => Ok(*one),
            [] => Err(Error::Denied),
            _ => Err(Error::Conflict),
        }
    }
    fn plan_json(&self) -> Vec<Value> {
        self.plan
            .iter()
            .map(|s| json!({ "n": s.n, "text": s.text, "to": s.to, "after": s.after, "state": s.state, "work": s.work, "returns": s.returns }))
            .collect()
    }

    fn step_done(&self, n: u64) -> bool {
        self.plan.iter().any(|s| s.n == n && s.state == "done")
    }

    /// SPEC-026 FR-5: why a task of a step cannot be handed out now: the step is not in the plan, is already
    /// started or done, or follows a step that is not done.
    fn step_blocked(&self, args: &Map<String, Value>) -> Option<Error> {
        let n = args.get("step").and_then(Value::as_u64)?;
        let Some(step) = self.plan.iter().find(|s| s.n == n) else {
            return Some(Error::Invalid);
        };
        if step.state == "failed" && step.returns >= RETURNS_MAX {
            return Some(Error::Conflict);
        }
        if step.state != "todo" && step.state != "failed" {
            return Some(Error::Conflict);
        }
        (!step.after.iter().all(|a| self.step_done(*a))).then_some(Error::Conflict)
    }

    fn step_started(&mut self, args: &Map<String, Value>, work: u64) {
        if let Some(n) = args.get("step").and_then(Value::as_u64)
            && let Some(step) = self.plan.iter_mut().find(|s| s.n == n)
        {
            if step.state == "failed" {
                step.returns += 1;
            }
            step.state = "doing".to_owned();
            step.work = Some(work);
        }
    }

    fn step_reported(&mut self, work: u64, status: &str) {
        if let Some(step) = self.plan.iter_mut().find(|s| s.work == Some(work)) {
            step.state = status.to_owned();
        }
    }

    /// The first step that has not started and whose dependencies are done.
    fn next_step(&self) -> Option<u64> {
        self.plan
            .iter()
            .find(|s| s.state == "todo" && s.after.iter().all(|a| self.step_done(*a)))
            .map(|s| s.n)
    }

    /// SPEC-026 FR-4: the prompt of the role of a seat: the one the owner gave to it, or the one of its invitation.
    fn prompt_of(&self, actor: Subject, invited: &str) -> Option<String> {
        let given = self
            .members
            .get(&actor)
            .and_then(|m| self.seat_roles.get(&m.token));
        self.role_prompt(given.map_or(invited, String::as_str))
    }

    /// SPEC-026 FR-3: the system prompt of a role: the one the owner wrote, or the one of the server.
    fn role_prompt(&self, role: &str) -> Option<String> {
        let key = role.trim().to_lowercase();
        self.roles
            .iter()
            .find(|(n, _)| n.to_lowercase() == key)
            .map(|(_, p)| p.clone())
            .or_else(|| {
                BUILTIN_ROLES
                    .iter()
                    .find(|(n, _)| *n == key)
                    .map(|(_, p)| (*p).to_owned())
            })
    }

    fn who(&self, subject: Subject) -> String {
        self.members
            .get(&subject)
            .map_or_else(String::new, |m| m.name.clone())
    }
    fn log(
        &mut self,
        kind: &'static str,
        from: String,
        to: String,
        task: u64,
        text: &str,
        at: u64,
    ) -> u64 {
        self.feed_seq += 1;
        self.feed.push(FeedItem {
            n: self.feed_seq,
            at,
            kind,
            from,
            to,
            task,
            text: text.to_owned(),
        });
        if self.feed.len() > FEED_MAX {
            self.feed.remove(0);
        }
        self.feed_seq
    }
    /// FR-16: the owner writes to one member; it wakes up with the line in `room_wait`.
    fn say(&mut self, target: Subject, text: &str, at: u64) {
        let to = self.who(target);
        let n = self.log("owner", "owner".to_owned(), to, 0, text, at);
        self.owner_msgs.push(OwnerMsg {
            to: target,
            text: text.to_owned(),
            n,
            heard: false,
        });
        self.bump_event(target);
    }
    /// The lines of the owner for `actor` that it has not heard, each handed over once.
    fn take_messages(&mut self, actor: Subject) -> Vec<Value> {
        let mut out = Vec::new();
        for msg in self
            .owner_msgs
            .iter_mut()
            .filter(|m| m.to == actor && !m.heard)
        {
            msg.heard = true;
            out.push(json!({ "n": msg.n, "from": "owner", "text": msg.text }));
        }
        self.owner_msgs.retain(|m| !m.heard);
        out
    }
    fn bump_event(&mut self, target: Subject) -> u64 {
        if target == UNBOUND_COORDINATOR {
            return self.seq;
        }
        self.seq += 1;
        self.member_events.insert(target, self.seq);
        self.seq
    }
    /// The paths of the others are shown to a member (SPEC-021-rooms-4 FR-7): the server cannot stop a chat on the
    /// owner key from writing, so the member is told which paths other tasks hold, never what those tasks say.
    fn tasks_json(&self, actor: Subject) -> Result<Vec<Value>, Error> {
        let items = self.room.inbox(actor)?;
        let own: BTreeSet<u64> = items.iter().map(|item| item.id.0).collect();
        let busy: Vec<&str> = self
            .leases
            .iter()
            .filter(|lease| !own.contains(&lease.work))
            .map(|lease| lease.path.as_str())
            .collect();
        Ok(items
            .into_iter()
            .map(|item| {
                let mut row = json!({
                    "id": item.id.0,
                    "brief": item.brief,
                    "phase": phase(item.phase),
                    "from_excerpt": item.origin.map(|o| o.excerpt),
                });
                if let Some(state) = self.check_state.get(&item.id.0) {
                    row["check"] = json!(state);
                }
                if let Some(result) = self.results.get(&item.id.0) {
                    row["result"] = json!(result);
                }
                if let Some(reason) = self.reasons.get(&item.id.0) {
                    row["reason"] = json!(reason);
                }
                if !busy.is_empty() && phase(item.phase) != "reported" {
                    row["busy"] = json!(busy);
                }
                row
            })
            .collect())
    }
    /// SPEC-021-rooms-2 FR-5: one next action for `actor` from its own state only — never another
    /// member's brief, report or invitation code.
    fn next_for(&self, actor: Subject) -> String {
        let Ok(items) = self.room.inbox(actor) else {
            return NEXT_DENIED.to_owned();
        };
        if let Some(item) = items.iter().find(|i| i.phase == Phase::Assigned) {
            return format!("next: подтвердить задание {} через room_ack", item.id.0);
        }
        if let Some(item) = items.iter().find(|i| i.phase == Phase::Received) {
            return format!(
                "next: выполнить задание {} и сдать отчёт через room_report (status: done, если нужный результат есть к концу, даже если он был раньше; иначе failed и причина в reason)",
                item.id.0
            );
        }
        if self.coordinator == actor {
            if self
                .room
                .progress(actor)
                .is_ok_and(|tasks| tasks.is_empty())
            {
                return NEXT_COORD_IDLE.to_owned();
            }
            let failed = self.room.progress(actor).ok().and_then(|tasks| {
                tasks
                    .iter()
                    .find(|t| {
                        phase(t.phase) == "reported"
                            && self.results.get(&t.id.0).is_some_and(|r| r == "failed")
                            && !tasks
                                .iter()
                                .any(|o| o.recipient == t.recipient && o.id.0 > t.id.0)
                    })
                    .map(|t| t.id.0)
            });
            if let Some(id) = failed {
                if let Some(step) = self.plan.iter().find(|s| s.work == Some(id)) {
                    return if step.returns >= RETURNS_MAX {
                        format!(
                            "next: шаг {} провалился {} раза подряд и больше не возвращается сам: объясни владельцу через room_say, что мешает, и жди его решения через room_wait",
                            step.n, step.returns
                        )
                    } else {
                        format!(
                            "next: шаг {} не выполнен, причина в reason в room_board: поправь текст и выдай шаг заново тому же исполнителю новым номером через room_assign со step: {}, или передай другому; если нельзя, объясни владельцу через room_say",
                            step.n, step.n
                        )
                    };
                }
                return format!(
                    "next: задание {id} не выполнено, причина в reason в room_board: исправь задание и выдай его заново новым номером через room_assign; если выполнить нельзя, объясни владельцу через room_say, что мешает и что нужно изменить"
                );
            }
            match self.next_step() {
                Some(n) => format!("next: выдать шаг {n} плана через room_assign со step: {n}"),
                None => "next: раздать задания через room_assign или ждать события через room_wait"
                    .to_owned(),
            }
        } else {
            "next: ждать задание через room_wait".to_owned()
        }
    }
}

#[derive(Clone)]
enum InviteTarget {
    /// Pre-assigned to one token id (manual coordinator or first-slice `room:invite` with `token`).
    Bound(String),
    /// Unbound coordinator phrase from `room:open` (FR-13).
    Coordinator,
    /// Unbound worker role phrase from `room:invite` or `room:open` (FR-1, FR-13).
    Role(String),
    /// One shared code for several seats (SPEC-021-rooms-3 FR-1): the role names that are still free, in order.
    Open(Vec<String>),
    /// SPEC-021-rooms-3 FR-9: one code for as many chats as the owner allows (no limit by default); every chat
    /// takes the next role `label N`.
    Any {
        label: String,
        taken: u64,
        limit: Option<u64>,
    },
}

struct Invite {
    hash: String,
    room: u64,
    target: InviteTarget,
    expires: u64,
    used: bool,
    /// The hash outlives a restart (SPEC-021-rooms-3 FR-6): a code of `room:open`.
    keep: bool,
}

#[derive(Default)]
struct Inner {
    rooms: BTreeMap<u64, Entry>,
    subjects: BTreeMap<String, Subject>,
    /// The latest room number given; numbers are never given twice, also across restarts.
    next_room: u64,
    next_subject: u64,
    invites: Vec<Invite>,
    /// What was last written of the kept hashes, to write again only what changed.
    saved_invites: String,
    /// Rooms due to be erased whose file would not go: told once, tried again at every sweep.
    stuck: BTreeSet<u64>,
    /// Joined subjects of rooms closed in this run (in memory only, no room text), so seated
    /// members receive `CLOSED` after `room:close` while outsiders still receive `DENIED` (FR-13).
    closed_members: BTreeMap<u64, BTreeSet<Subject>>,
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
    fn pending_role_invites(&self, room: u64, now: u64) -> usize {
        self.invites
            .iter()
            .filter(|i| {
                i.room == room
                    && !i.used
                    && i.expires > now
                    && matches!(i.target, InviteTarget::Role(_))
            })
            .count()
    }
    /// A one-time 128-bit code for `target` in `room`; only its SHA-256 hash is kept, and only in
    /// memory.
    fn make_invite(
        &mut self,
        room: u64,
        target: InviteTarget,
        now: u64,
        ttl: u64,
    ) -> Option<(String, u64)> {
        let mut code = String::new();
        for _ in 0..16 {
            let mut random = [0u8; 4];
            getrandom::fill(&mut random).ok()?;
            let candidate = readable_code(random);
            let hash = digest(&candidate);
            if !self.invites.iter().any(|i| i.hash == hash) {
                code = candidate;
                break;
            }
        }
        if code.is_empty() {
            return None;
        }
        self.invites.retain(|i| !i.used && i.expires > now);
        let expires = now + ttl;
        self.invites.push(Invite {
            hash: digest(&code),
            room,
            target,
            expires,
            used: false,
            keep: ttl == OPEN_INVITE_MS,
        });
        Some((code, minutes_left(now, expires)))
    }
}

/// What is kept of a room on disk (SPEC-021-rooms-2 FR-3): the model, the members by token id and
/// name, event sequence numbers, and when it last changed. Never a code of an invitation, its hash
/// or a secret of a token.
fn kept(number: u64, entry: &Entry) -> Value {
    let s = entry.room.snapshot();
    let members: Vec<Value> = entry
        .members
        .iter()
        .map(|(subject, m)| {
            json!({ "subject": subject.0, "token": m.token, "name": m.name, "member_id": m.id })
        })
        .collect();
    let events: Vec<Value> = entry
        .members
        .keys()
        .map(|subject| {
            json!({
                "subject": subject.0,
                "seq": entry.member_events.get(subject).copied().unwrap_or(0),
                "seen": entry.seen_seq.get(subject).copied().unwrap_or(0),
            })
        })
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
        "seq": entry.seq,
        "events": events,
        "members": members,
        "leases": entry.leases.iter().map(|l| json!({ "path": l.path, "holder": l.holder, "work": l.work })).collect::<Vec<_>>(),
        "task_paths": entry.task_paths.iter().map(|(w, p)| json!({ "work": w, "paths": p })).collect::<Vec<_>>(),
        "stalled": entry.stalled.iter().collect::<Vec<_>>(),
        "checks": entry.checks, "auto_accept": entry.auto_accept,
        "results": entry.results.iter().map(|(id, r)| (id.to_string(), json!(r))).collect::<Map<String, Value>>(),
        "reasons": entry.reasons.iter().map(|(id, r)| (id.to_string(), json!(r))).collect::<Map<String, Value>>(),
        "feed_seq": entry.feed_seq,
        "feed": entry.feed.iter().skip(entry.feed.len().saturating_sub(FEED_SAVED)).map(|f| json!({ "n": f.n, "at": f.at, "kind": f.kind, "from": f.from, "to": f.to, "task": f.task, "text": f.text })).collect::<Vec<_>>(),
        "check_state": entry.check_state.iter().map(|(id, s)| (id.to_string(), json!(s))).collect::<Map<String, Value>>(),
        "pending": entry.pending.iter().map(|(id, p)| json!({ "id": id, "to": p.to, "brief": p.brief, "after": p.after, "blocked": p.blocked, "keys": p.keys, "folder": p.folder })).collect::<Vec<_>>(),
        "folders": entry.folders.iter().map(|(t, f)| json!({ "token": t, "folder": f })).collect::<Vec<_>>(),
        "waits": entry.waits.iter().map(|(t, w)| json!({ "token": t, "wait": w })).collect::<Vec<_>>(),
        "roles": entry.roles.iter().map(|(n, p)| json!({ "name": n, "prompt": p })).collect::<Vec<_>>(),
        "seat_roles": entry.seat_roles.iter().map(|(t, r)| json!({ "token": t, "role": r })).collect::<Vec<_>>(),
        "plan": entry.plan_json(),
        "spend": crate::spend::kept(&entry.spend),
        "advisor": entry.advisor,
        "grants": crate::grant::kept(&entry.grants),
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
        .enumerate()
        .map(|(index, x)| {
            Some((
                subject(&x["subject"])?,
                Member {
                    token: text(&x["token"])?,
                    name: text(&x["name"])?,
                    // A room kept before member ids existed gets them in the order of its list.
                    id: x["member_id"].as_u64().unwrap_or(index as u64 + 1),
                },
            ))
        })
        .collect::<Option<BTreeMap<_, _>>>()?;
    let ids: BTreeSet<u64> = members.values().map(|m| m.id).collect();
    if ids.len() != members.len() || ids.contains(&0) {
        return None;
    }
    let next_member = ids.iter().next_back().map_or(1, |last| last + 1);
    let leases: Vec<Lease> = v["leases"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| {
                    Some(Lease {
                        path: x["path"].as_str()?.to_owned(),
                        holder: x["holder"].as_str()?.to_owned(),
                        work: x["work"].as_u64()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let task_paths: BTreeMap<u64, Vec<String>> = v["task_paths"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| {
                    let paths = x["paths"]
                        .as_array()?
                        .iter()
                        .map(|p| p.as_str().map(str::to_owned))
                        .collect::<Option<Vec<String>>>()?;
                    Some((x["work"].as_u64()?, paths))
                })
                .collect()
        })
        .unwrap_or_default();
    let stalled: BTreeSet<u64> = v["stalled"]
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let checks: Vec<String> = v["checks"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let auto_accept = v["auto_accept"].as_bool().unwrap_or(false);
    // FR-27: the result, the reason and the feed outlive a restart.
    let text_map = |key: &str| -> BTreeMap<u64, String> {
        v[key]
            .as_object()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|(id, s)| Some((id.parse().ok()?, s.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default()
    };
    let results = text_map("results");
    let reasons = text_map("reasons");
    let feed: Vec<FeedItem> = v["feed"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| {
                    Some(FeedItem {
                        n: x["n"].as_u64()?,
                        at: x["at"].as_u64().unwrap_or(0),
                        kind: match x["kind"].as_str()? {
                            "assign" => "assign",
                            "ack" => "ack",
                            "report" => "report",
                            "owner" => "owner",
                            _ => "member",
                        },
                        from: x["from"].as_str().unwrap_or_default().to_owned(),
                        to: x["to"].as_str().unwrap_or_default().to_owned(),
                        task: x["task"].as_u64().unwrap_or(0),
                        text: x["text"].as_str().unwrap_or_default().to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let feed_seq = v["feed_seq"]
        .as_u64()
        .unwrap_or(0)
        .max(feed.last().map_or(0, |f| f.n));
    // A check that was running when the server stopped did not end: it is not_run, never passed.
    let check_state: BTreeMap<u64, String> = v["check_state"]
        .as_object()
        .map(|items| {
            items
                .iter()
                .filter_map(|(id, s)| {
                    let state = match s.as_str()? {
                        "running" => "not_run",
                        other => other,
                    };
                    Some((id.parse().ok()?, state.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    let waits: BTreeMap<String, u64> = v["waits"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| Some((x["token"].as_str()?.to_owned(), x["wait"].as_u64()?)))
                .collect()
        })
        .unwrap_or_default();
    let roles: BTreeMap<String, String> = v["roles"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| {
                    Some((
                        x["name"].as_str()?.to_owned(),
                        x["prompt"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let plan: Vec<Step> = v["plan"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| {
                    Some(Step {
                        n: x["n"].as_u64()?,
                        text: x["text"].as_str()?.to_owned(),
                        to: x["to"].as_str().unwrap_or_default().to_owned(),
                        after: x["after"]
                            .as_array()
                            .map(|a| a.iter().filter_map(Value::as_u64).collect())
                            .unwrap_or_default(),
                        state: x["state"].as_str().unwrap_or("todo").to_owned(),
                        work: x["work"].as_u64(),
                        returns: x["returns"].as_u64().unwrap_or(0) as u32,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let seat_roles: BTreeMap<String, String> = v["seat_roles"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| {
                    Some((
                        x["token"].as_str()?.to_owned(),
                        x["role"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let folders: BTreeMap<String, String> = v["folders"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| {
                    Some((
                        x["token"].as_str()?.to_owned(),
                        x["folder"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let pending: BTreeMap<u64, Pending> = v["pending"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|x| {
                    Some((
                        x["id"].as_u64()?,
                        Pending {
                            to: x["to"].as_u64()?,
                            brief: x["brief"].as_str()?.to_owned(),
                            after: x["after"]
                                .as_array()?
                                .iter()
                                .filter_map(Value::as_u64)
                                .collect(),
                            blocked: x["blocked"].as_bool().unwrap_or(false),
                            keys: x["keys"]
                                .as_array()
                                .map(|k| {
                                    k.iter()
                                        .filter_map(|v| v.as_str().map(str::to_owned))
                                        .collect()
                                })
                                .unwrap_or_default(),
                            folder: x["folder"].as_str().map(str::to_owned),
                        },
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let restored = now_ms();
    let last_call: BTreeMap<String, u64> = leases
        .iter()
        .map(|l| (l.holder.clone(), restored))
        .collect();
    // Every bound seat is a member's and every member has a seat, once; an unclaimed coordinator
    // placeholder seat may stand alone only while it is still `Invited`.
    let model = room.snapshot();
    let seated: BTreeSet<Subject> = model.seats.iter().map(|x| x.subject).collect();
    let coordinator = subject(&v["coordinator"])?;
    if coordinator != model.coordinator
        || members.len() != listed.len()
        || members.contains_key(&UNBOUND_COORDINATOR)
    {
        return None;
    }
    let mut expected = members.keys().copied().collect::<BTreeSet<_>>();
    if coordinator == UNBOUND_COORDINATOR
        && model
            .seats
            .iter()
            .any(|x| x.subject == UNBOUND_COORDINATOR && x.state == SeatState::Invited)
    {
        expected.insert(UNBOUND_COORDINATOR);
    }
    if expected != seated {
        return None;
    }
    let mut seq = v["seq"].as_u64().unwrap_or(0);
    let mut member_events = BTreeMap::new();
    let mut seen_seq = BTreeMap::new();
    if let Some(items) = v["events"].as_array() {
        for item in items {
            let s = subject(&item["subject"])?;
            if !members.contains_key(&s) {
                return None;
            }
            let ev = item["seq"].as_u64()?;
            let seen = item["seen"].as_u64()?;
            seq = seq.max(ev).max(seen);
            member_events.insert(s, ev);
            seen_seq.insert(s, seen);
        }
    }
    Some((
        number,
        Entry {
            room,
            goal: text(&v["goal"])?,
            coordinator,
            members,
            touched: v["touched_ms"].as_u64()?,
            seq,
            member_events,
            feed,
            feed_seq,
            results,
            reasons,
            owner_msgs: Vec::new(),
            seen_seq,
            empty_waits: BTreeMap::new(),
            next_member,
            leases,
            task_paths,
            stalled,
            last_call,
            folders,
            scopes: BTreeMap::new(),
            pending,
            checks,
            auto_accept,
            check_state,
            waits,
            roles,
            seat_roles,
            plan,
            spend: crate::spend::unkept(&v["spend"])?,
            advisor: v["advisor"].as_bool().unwrap_or(false),
            grants: crate::grant::unkept(&v["grants"]),
        },
    ))
}

fn parse_open_roles(raw: Option<&Value>) -> Result<Vec<String>, Value> {
    match raw {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(v) if v.is_u64() => {
            let count = usize::try_from(v.as_u64().unwrap_or(0)).unwrap_or(AGENTS);
            if 1usize.saturating_add(count) > AGENTS {
                Err(fail("LIMIT", "The room has 64 agents already"))
            } else {
                Ok((1..=count).map(|i| format!("role-{i}")).collect())
            }
        }
        Some(Value::Array(items)) => {
            if 1usize.saturating_add(items.len()) > AGENTS {
                return Err(fail("LIMIT", "The room has 64 agents already"));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(role) = item.as_str().map(|s| s.trim().to_owned()) else {
                    return Err(fail("INVALID", "Each role must be a non-empty string"));
                };
                if role.is_empty() || role == "coordinator" || role.chars().count() > ROLE {
                    return Err(fail("INVALID", "Pick another role"));
                }
                out.push(role);
            }
            Ok(out)
        }
        Some(_) => Err(fail("INVALID", "roles must be a role count or list")),
    }
}

/// SPEC-021-rooms-4 FR-2: one report to check: the commands of the owner, and the folder of the member.
#[derive(Clone)]
pub struct CheckJob {
    pub room: u64,
    pub id: u64,
    pub commands: Vec<String>,
    pub folder: Option<String>,
}

type Checker = Arc<dyn Fn(CheckJob) + Send + Sync>;

const CHECKS: usize = 5;
const CHECK_CHARS: usize = 512;

/// SPEC-021-rooms-4 FR-1: at most 5 commands of 1 to 512 characters, none empty.
fn parse_checks(raw: Option<&Value>) -> Result<Vec<String>, Value> {
    match raw {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() <= CHECKS => items
            .iter()
            .map(|v| match v.as_str().map(str::trim) {
                Some(c) if !c.is_empty() && c.chars().count() <= CHECK_CHARS => Ok(c.to_owned()),
                _ => Err(fail(
                    "INVALID",
                    "A check is a command of 1 to 512 characters",
                )),
            })
            .collect(),
        Some(_) => Err(fail(
            "INVALID",
            "checks must be a list of at most 5 commands",
        )),
    }
}

pub struct Rooms {
    on: bool,
    /// SPEC-022 FR-1: without subagents the owner sees no spending and sets no limits.
    subagents: AtomicBool,
    /// SPEC-022 FR-17: the setting Subagents by API is Disabled: no new request of an advisor.
    advisor_off: AtomicBool,
    /// SPEC-022 FR-17: the setting is With a confirmation: every request of the advisor has a card.
    advisor_confirm: AtomicBool,
    access: Arc<Access>,
    store: Box<dyn Store>,
    inner: Mutex<Inner>,
    wake: Notify,
    /// FR-17: told when the seat of a token ends, so that its background jobs end with it.
    released: Mutex<Option<Released>>,
    /// SPEC-021-rooms-4 FR-2: told with every report that has checks to run.
    checker: Mutex<Option<Checker>>,
    /// SPEC-022 task 12: the workers of each room as the panel shows them; told by the table of workers.
    workers_shown: Mutex<BTreeMap<u64, Value>>,
    /// SPEC-022 task 12: stops a worker for the owner; set by the table of workers.
    worker_stop: Mutex<Option<WorkerStop>>,
    /// FR-17: tells the table of workers to stop every worker that runs (the setting Off).
    workers_off: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// FR-17: the requests of the advisor that run end when this is cancelled (the setting Off).
    advisor_stop: Mutex<tokio_util::sync::CancellationToken>,
}

/// Stops the worker of a room; says whether there is such a worker.
pub type WorkerStop = Box<dyn Fn(u64, u64) -> bool + Send + Sync>;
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
            subagents: AtomicBool::new(false),
            advisor_off: AtomicBool::new(false),
            advisor_confirm: AtomicBool::new(false),
            access,
            store,
            inner: Mutex::new(Inner::default()),
            wake: Notify::new(),
            released: Mutex::new(None),
            checker: Mutex::new(None),
            workers_shown: Mutex::new(BTreeMap::new()),
            worker_stop: Mutex::new(None),
            workers_off: Mutex::new(None),
            advisor_stop: Mutex::new(tokio_util::sync::CancellationToken::new()),
        };
        if on {
            rooms.restore();
        }
        rooms
    }
    /// SPEC-022 FR-4, FR-17: the room whose coordinator `who` is and which the owner allowed to ask
    /// the advisor; otherwise the code of the refusal.
    pub fn advisor_room(&self, who: &Principal) -> Result<u64, &'static str> {
        if !self.subagents.load(Ordering::Relaxed) || self.advisor_off.load(Ordering::Relaxed) {
            return Err("OFF");
        }
        let mut inner = self.lock();
        let actor = inner.subject(&who.id);
        let Some((number, entry)) = inner.rooms.iter().find(|(_, e)| {
            e.room
                .seat_state(actor)
                .is_some_and(|state| state != SeatState::Revoked)
        }) else {
            return Err("DENIED");
        };
        if entry.coordinator != actor {
            return Err("DENIED");
        }
        if !entry.advisor {
            return Err("NO_GRANT");
        }
        Ok(*number)
    }
    /// SPEC-022 FR-5, FR-17: grants are proposed and given only while the rooms and the
    /// sub-agents are on and the setting is not Disabled.
    pub fn grants_open(&self) -> bool {
        self.on
            && self.subagents.load(Ordering::Relaxed)
            && !self.advisor_off.load(Ordering::Relaxed)
    }
    /// FR-17: the table of workers tells how to stop every worker that runs.
    pub fn on_workers_off(&self, stop: Box<dyn Fn() + Send + Sync>) {
        *self.workers_off.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop);
    }
    /// FR-17: ends while it is cancelled by the setting Off; a request of the advisor waits on it.
    pub fn advisor_token(&self) -> tokio_util::sync::CancellationToken {
        self.advisor_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    /// FR-17: the setting Off ends the requests that run and stops the workers that run.
    fn interrupt_advisor(&self) {
        {
            let mut token = self.advisor_stop.lock().unwrap_or_else(|e| e.into_inner());
            token.cancel();
            *token = tokio_util::sync::CancellationToken::new();
        }
        if let Some(stop) = self
            .workers_off
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            stop();
        }
    }
    /// SPEC-022 FR-17: the setting is With a confirmation, so each request of the advisor has a card.
    pub fn advisor_confirms(&self) -> bool {
        self.advisor_confirm.load(Ordering::Relaxed) && !self.advisor_off.load(Ordering::Relaxed)
    }
    /// SPEC-022 FR-5: the room whose coordinator `who` is; otherwise the code of the refusal.
    pub fn coordinator_room(&self, who: &Principal) -> Result<u64, &'static str> {
        if !self.grants_open() {
            return Err("OFF");
        }
        let mut inner = self.lock();
        let actor = inner.subject(&who.id);
        inner
            .rooms
            .iter()
            .find(|(_, e)| {
                e.room
                    .seat_state(actor)
                    .is_some_and(|state| state != SeatState::Revoked)
            })
            .filter(|(_, e)| e.coordinator == actor)
            .map(|(number, _)| *number)
            .ok_or("DENIED")
    }
    /// SPEC-022 FR-5: one change of the grants of a room that is open; `None` without the room.
    /// It is kept on disk at once, and the window is told; the waiting chats are not woken.
    pub fn grants<T>(
        &self,
        room: u64,
        change: impl FnOnce(&mut mcp_terminal_core::grant::Grants) -> T,
    ) -> Option<T> {
        let mut inner = self.lock();
        let entry = inner.rooms.get_mut(&room)?;
        let before = entry.grants.clone();
        let out = change(&mut entry.grants);
        if entry.grants != before {
            entry.touched = now_ms();
            self.keep(&inner, room, "subagent");
            drop(inner);
            let _ = crate::control::emit(json!({ "type": "room:changed" }));
        }
        Some(out)
    }
    pub fn set_subagents(&self, on: bool) {
        self.subagents.store(on, Ordering::Relaxed);
    }
    /// SPEC-022 task 12: the workers of a room as the panel shows them; the card tells when they change.
    pub fn show_workers(&self, room: u64, view: Value) {
        let changed = {
            let mut shown = self.workers_shown.lock().unwrap_or_else(|e| e.into_inner());
            let empty = view.as_array().is_some_and(Vec::is_empty);
            match empty {
                true => shown.remove(&room).is_some(),
                false => shown
                    .insert(room, view.clone())
                    .is_none_or(|before| before != view),
            }
        };
        if changed {
            let _ = crate::control::emit(json!({ "type": "room:changed" }));
        }
    }

    /// SPEC-022 task 12: the table of workers tells how to stop one of them.
    pub fn on_worker_stop(&self, stop: WorkerStop) {
        *self.worker_stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop);
    }

    /// SPEC-022 task 12: the owner stops a worker; false when there is no such worker.
    pub fn stop_worker(&self, room: u64, worker: u64) -> bool {
        let stop = self.worker_stop.lock().unwrap_or_else(|e| e.into_inner());
        stop.as_ref().is_some_and(|stop| stop(room, worker))
    }

    /// SPEC-022 FR-3: one change of the ledger of a room that is open; `None` without the room.
    /// It is kept on disk at once, and the window is told; the waiting chats are not woken.
    pub fn ledger<T>(&self, room: u64, change: impl FnOnce(&mut Ledger) -> T) -> Option<T> {
        let mut inner = self.lock();
        let entry = inner.rooms.get_mut(&room)?;
        let before = entry.spend.clone();
        let out = change(&mut entry.spend);
        if entry.spend != before {
            entry.touched = now_ms();
            self.keep(&inner, room, "subagent");
            drop(inner);
            let _ = crate::control::emit(json!({ "type": "room:changed" }));
        }
        Some(out)
    }
    /// FR-17: `f` is told with the token whenever the seat of a token ends: revoked, or its room
    /// closed, erased or expired.
    pub fn on_release(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        *self.released.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
    }
    /// SPEC-021-rooms-4 FR-2: `f` runs the commands of a report and tells `finish_check` how it ended.
    pub fn on_check(&self, f: impl Fn(CheckJob) + Send + Sync + 'static) {
        *self.checker.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
    }
    fn start_check(&self, job: CheckJob) {
        let hook = self
            .checker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match hook {
            Some(run) => run(job),
            None => self.finish_check(job.room, job.id, "not_run"),
        }
    }
    /// SPEC-021-rooms-4 FR-3: the check of task `id` ended with `state`; the coordinator and the holder are woken.
    /// Only the state is kept, never the output of a command.
    /// SPEC-021-rooms-4 FR-25: a room changed. Waiting chats wake up and the window is told, so that it redraws
    /// without asking on a timer.
    fn changed(&self) {
        self.wake.notify_waiters();
        let _ = crate::control::emit(json!({ "type": "room:changed" }));
    }
    pub fn finish_check(&self, room: u64, id: u64, state: &str) {
        let mut inner = self.lock();
        let Some(entry) = inner.rooms.get_mut(&room) else {
            return;
        };
        if entry.check_state.get(&id).map(String::as_str) != Some("running") {
            return;
        }
        entry.check_state.insert(id, state.to_owned());
        if state == "passed" && entry.auto_accept && entry.room.accept(OWNER, WorkId(id)).is_ok() {
            entry.settle();
        }
        let coordinator = entry.coordinator;
        entry.bump_event(coordinator);
        let holder = entry
            .room
            .snapshot()
            .work
            .iter()
            .find(|w| w.item.id.0 == id)
            .map(|w| w.recipient);
        if let Some(holder) = holder {
            entry.bump_event(holder);
        }
        let _ = self.keep(&inner, room, "check");
        drop(inner);
        self.note("ROOM_CHECK", room, "server", state);
        self.changed();
    }
    fn released(&self, token: &str) {
        let hook = self
            .released
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook(token);
        }
    }
    /// FR-17: whether `token` holds a seat in a room that is open: such a caller works in a private
    /// browser context of its own.
    pub fn is_member(&self, token: &str) -> bool {
        if !self.on {
            return false;
        }
        let inner = self.lock();
        let Some(&subject) = inner.subjects.get(token) else {
            return false;
        };
        inner.rooms.values().any(|entry| {
            entry
                .room
                .seat_state(subject)
                .is_some_and(|state| state != SeatState::Revoked)
        })
    }
    /// FR-17: the working directory of `token` while it is a member of a room that gave it a
    /// folder; `None` for everyone else, who share one.
    pub fn member_scope(&self, token: &str) -> Option<Arc<Mutex<String>>> {
        if !self.on {
            return None;
        }
        let mut inner = self.lock();
        for entry in inner.rooms.values_mut() {
            if let Some(folder) = entry.folders.get(token).cloned() {
                return Some(
                    entry
                        .scopes
                        .entry(token.to_owned())
                        .or_insert_with(|| Arc::new(Mutex::new(folder)))
                        .clone(),
                );
            }
        }
        None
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
        let now = now_ms();
        for item in loaded
            .invites
            .as_ref()
            .filter(|v| v["version"] == 1)
            .and_then(|v| v["invites"].as_array())
            .into_iter()
            .flatten()
        {
            let (Some(hash), Some(room), Some(expires)) = (
                item["hash"].as_str(),
                item["room"].as_u64(),
                item["expires"].as_u64(),
            ) else {
                continue;
            };
            if expires <= now || !inner.rooms.contains_key(&room) {
                continue;
            }
            let t = &item["target"];
            let text = |k: &str| t[k].as_str().map(str::to_owned);
            let target = match t["kind"].as_str() {
                Some("bound") => text("token").map(InviteTarget::Bound),
                Some("coordinator") => Some(InviteTarget::Coordinator),
                Some("any") => Some(InviteTarget::Any {
                    label: t["label"].as_str().unwrap_or("Member").to_owned(),
                    taken: t["taken"].as_u64().unwrap_or(0),
                    limit: t["limit"].as_u64(),
                }),
                Some("role") => text("role").map(InviteTarget::Role),
                Some("open") => t["roles"].as_array().map(|roles| {
                    InviteTarget::Open(
                        roles
                            .iter()
                            .filter_map(|r| r.as_str().map(str::to_owned))
                            .collect(),
                    )
                }),
                _ => None,
            };
            if let Some(target) = target {
                inner.invites.push(Invite {
                    hash: hash.to_owned(),
                    room,
                    target,
                    expires,
                    used: false,
                    keep: true,
                });
            }
        }
        self.sweep(&mut inner, now);
        self.sync_revoked(&mut inner, now);
    }

    /// FR-9: ends the bookings of idle holders in every room and keeps what changed.
    fn expire_all(&self, inner: &mut Inner, now: u64) {
        let changed: Vec<u64> = inner
            .rooms
            .iter_mut()
            .filter_map(|(n, e)| e.expire_leases(now).then_some(*n))
            .collect();
        for number in changed {
            let _ = self.keep(inner, number, "owner");
            self.note("ROOM_LEASE_IDLE", number, "owner", "ok");
        }
    }

    /// Every booking of every room, with the room that holds it.
    fn all_leases(inner: &Inner) -> Vec<(u64, Lease)> {
        inner
            .rooms
            .iter()
            .flat_map(|(n, e)| e.leases.iter().map(move |l| (*n, l.clone())))
            .collect()
    }

    /// A booking made by hand, for the tests of the places that ask `write_blocked`.
    #[cfg(test)]
    pub fn book_for_test(&self, room: u64, path: &str, holder: &str) {
        let mut inner = self.lock();
        if let Some(entry) = inner.rooms.get_mut(&room) {
            entry.leases.push(Lease {
                path: lease_key(path),
                holder: holder.to_owned(),
                work: 0,
            });
        }
    }

    /// FR-8: a write to any of `paths` (resolved, as the file tools spell them) by `token` is
    /// refused when another token holds a booking that is the path, inside it or around it.
    pub fn write_blocked(&self, token: Option<&str>, paths: &[String]) -> bool {
        if !self.on {
            return false;
        }
        // SPEC-021-rooms-4 FR-21: a call without a named token cannot be told from the holder, so it is
        // never refused; the bookings only keep named tokens apart.
        if token.is_none() {
            return false;
        }
        let mut inner = self.lock();
        self.expire_all(&mut inner, now_ms());
        let keys: Vec<String> = paths.iter().map(|p| lease_key(p)).collect();
        inner
            .rooms
            .values()
            .flat_map(|e| e.leases.iter())
            .any(|l| Some(l.holder.as_str()) != token && keys.iter().any(|k| overlaps(k, &l.path)))
    }

    /// FR-9: a call of `token`, of a room tool or of a file tool, keeps its bookings for five
    /// more minutes, unless they have ended already.
    pub fn touch(&self, token: &str) {
        if !self.on {
            return;
        }
        let mut inner = self.lock();
        let now = now_ms();
        self.expire_all(&mut inner, now);
        for entry in inner.rooms.values_mut() {
            if entry.leases.iter().any(|l| l.holder == token) {
                entry.last_call.insert(token.to_owned(), now);
            }
        }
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

    /// FR-6, FR-16, AC4, AC12: revoking a token in the Tokens panel (`token:revoke`) removes its
    /// seats and wakes any parked `room_wait` immediately with `DENIED`.
    pub fn on_token_revoked(&self, token_id: &str) {
        if !self.on {
            return;
        }
        {
            let mut inner = self.lock();
            let now = now_ms();
            self.revoke_token_seats(&mut inner, token_id, now);
        }
        self.changed();
    }

    fn revoke_token_seats(&self, inner: &mut Inner, token_id: &str, now: u64) {
        let Some(&subject) = inner.subjects.get(token_id) else {
            return;
        };
        let numbers: Vec<u64> = inner.rooms.keys().copied().collect();
        let mut changed = Vec::new();
        for number in numbers {
            let needs_revoke = inner
                .rooms
                .get(&number)
                .and_then(|e| e.room.seat_state(subject))
                .is_some_and(|st| st != SeatState::Revoked);
            if needs_revoke
                && let Some(entry) = inner.rooms.get_mut(&number)
                && entry.room.revoke(OWNER, subject).is_ok()
            {
                entry.touched = now;
                entry.empty_waits.remove(&subject);
                entry.release_holder(token_id);
                entry.settle();
                self.released(token_id);
                changed.push(number);
            }
        }
        inner
            .invites
            .retain(|i| !matches!(&i.target, InviteTarget::Bound(t) if t == token_id));
        for number in changed {
            let _ = self.keep(inner, number, "owner");
            self.note("ROOM_OWNER_REVOKE", number, "owner", "ok");
        }
    }

    fn sync_revoked(&self, inner: &mut Inner, now: u64) {
        let revoked_tokens: Vec<String> = inner
            .subjects
            .keys()
            .filter(|id| self.access.revoked(id))
            .cloned()
            .collect();
        for token_id in revoked_tokens {
            self.revoke_token_seats(inner, &token_id, now);
        }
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
        let mut erased_any = false;
        for number in due {
            if self.store.remove(number).is_ok() {
                if let Some(entry) = inner.rooms.remove(&number) {
                    for member in entry.members.values() {
                        self.released(&member.token);
                    }
                }
                inner.invites.retain(|i| i.room != number);
                inner.stuck.remove(&number);
                inner.closed_members.remove(&number);
                self.note("ROOM_EXPIRED", number, "-", "erased");
                erased_any = true;
            } else if inner.stuck.insert(number) {
                self.note("ROOM_SAVE_FAILED", number, "-", "erase");
            }
        }
        if erased_any {
            self.changed();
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

    /// The descriptors of the six agent tools, in the order of [`TOOLS`] (FR-12).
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
        let tools = vec![
            json!({
                "name": "room_join",
                "description": "Join an agent room with a one-time invitation code (`code`), or recover your existing seat and role card after context loss by passing `room` without a code.",
                "inputSchema": schema(
                    json!({
                        "code": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "room": room,
                    }),
                    &[],
                )
            }),
            json!({ "name": "room_board", "description": "The goal of a room you joined and your tasks; for the coordinator also every other member: member_id, name, role, state of the seat and the phase of its tasks, never their texts.", "inputSchema": schema(json!({ "room": room }), &["room"]) }),
            json!({ "name": "room_assign", "description": "Coordinator only: give a member a task. `to` is the member_id from room_board, or the name when only one live member has it. `paths` books up to 16 files or folders for the task: nobody else can write them until its report is handed in. `folder` is the folder the member works in: relative paths, commands and background jobs start there until its seat ends.", "inputSchema": schema(json!({ "room": room, "id": id, "step": { "type": "integer", "minimum": 1, "description": "The step of the plan this task carries out; it waits until the steps it follows are done" }, "to": { "type": "string", "minLength": 1, "maxLength": 64 }, "brief": { "type": "string", "minLength": 1, "maxLength": 2048 }, "paths": { "type": "array", "maxItems": 16, "items": { "type": "string", "minLength": 1, "maxLength": 512 } }, "folder": { "type": "string", "minLength": 1, "maxLength": 512 } }), &["room", "id", "to", "brief"]) }),
            json!({ "name": "room_ack", "description": "Confirm that you received one of your tasks.", "inputSchema": schema(json!({ "room": room, "id": id }), &["room", "id"]) }),
            json!({ "name": "room_report", "description": "Hand in the report of one of your tasks, once, and mark it with `status`: `done` when the result you were asked for exists at the end, even if it was there before you started, `failed` when it is not (and say why in `reason`: the coordinator reads only that). `offer` is an exact part of the report you agree to pass on; only the owner can pass it to someone.", "inputSchema": schema(json!({ "room": room, "id": id, "body": { "type": "string", "minLength": 1, "maxLength": 8192 }, "offer": { "type": "string", "minLength": 1, "maxLength": 2048 }, "status": { "type": "string", "enum": ["done", "failed"], "description": "done: the result you were asked for exists at the end, even if it was there before; failed: it does not (and say why in `reason`: the coordinator reads only that)" } , "reason": { "type": "string", "maxLength": 300, "description": "With status failed: why, in one or two sentences. The coordinator reads only this." } }), &["room", "id", "body"]) }),
            json!({ "name": "room_say", "description": "Write a line to the owner of the room: a question, a status or the answer to what the owner wrote. Only the owner reads it; no other member does.", "inputSchema": schema(json!({ "room": room, "text": { "type": "string", "minLength": 1, "maxLength": 2048 } }), &["room", "text"]) }),
            json!({ "name": "room_plan", "description": "Coordinator only: write the plan of the room, 1 to 12 steps in order. A step has `text`, the member it is for (`to`, optional) and `after`, the numbers of earlier steps it waits for. Hand a step out with room_assign and `step`; it is not handed out until the steps it follows are done. The plan can be written again only while no step has started; the owner may edit a step that has not started.", "inputSchema": schema(json!({ "room": room, "steps": { "type": "array", "minItems": 1, "maxItems": 12, "items": { "type": "object", "properties": { "text": { "type": "string", "minLength": 1, "maxLength": 300 }, "to": { "type": "string", "maxLength": 64 }, "after": { "type": "array", "maxItems": 11, "items": { "type": "integer", "minimum": 1 } } }, "required": ["text"], "additionalProperties": false } } }), &["room", "steps"]) }),
            json!({
                "name": "room_wait",                "description": "Wait for your next room event (an assignment, a handoff, a line from the owner, room closure or revocation). Returns at once when an unseen event is already waiting; otherwise holds 45 s, then longer (up to 240 s) while nothing happens, and answers keepalive, or park_limit after 30 minutes without an event.",
                "inputSchema": schema(
                    json!({
                        "room": room,
                        "since": { "type": "integer", "minimum": 0, "description": "Optional last event seq you already handled" },
                    }),
                    &["room"],
                )
            }),
        ];
        tools
    }

    /// SPEC-021-rooms-3 FR-8: a chat on the owner key is known by the personal room number that `room_join` gave it:
    /// a long number that goes where every tool wants `room`. The seat is kept under the hash of the number, never
    /// under the number itself. Returns the seat and the room it is in.
    fn personal_seat(&self, personal: u64) -> Option<(Principal, u64)> {
        if !(PERSONAL_MIN..PERSONAL_MAX).contains(&personal) {
            return None;
        }
        let id = handle_subject(&personal.to_string());
        let inner = self.lock();
        if !inner.subjects.contains_key(&id) {
            return None;
        }
        let room = inner
            .rooms
            .iter()
            .find(|(_, entry)| entry.members.values().any(|m| m.token == id))
            .map(|(number, _)| *number)?;
        Some((
            Principal {
                id,
                name: format!("chat-{}", personal % 10_000),
                read_only: false,
                legacy: false,
                oauth: false,
            },
            room,
        ))
    }

    /// A chat on the owner key (SPEC-021-rooms-3 FR-8): the key principal when the named tokens are on; with them
    /// off (FR-14) nobody has a principal and every caller is the owner.
    fn owner_key(&self, who: Option<&Principal>) -> bool {
        who.map_or_else(|| !self.access.on(), |w| w.legacy && !w.read_only)
    }
    /// A seat of a chat on the owner key (FR-8) is no access token and cannot be revoked as one: it lives as
    /// long as its room does. Every other seat lives as long as its token.
    fn alive(&self, who: &Principal) -> bool {
        who.id.starts_with("h:") || self.access.still(&who.id)
    }
    /// FR-1, FR-16: only a live named or OAuth token with the full right takes part.
    fn member(&self, who: Option<&Principal>) -> Result<Principal, String> {
        match who {
            Some(who) if !who.legacy && !who.read_only && self.access.still(&who.id) => {
                Ok(who.clone())
            }
            _ => Err("DENIED: rooms need a live access token with the full right".to_owned()),
        }
    }

    /// One agent tool. Every answer and refusal ends with a `next:` line (FR-5).
    pub async fn call(
        &self,
        who: Option<&Principal>,
        tool: &str,
        args: Option<&Map<String, Value>>,
        cancel: &CancellationToken,
        resolved: Resolved,
    ) -> Result<String, String> {
        if !self.on {
            return Err(with_next("OFF: rooms are off (SWARM=off)", NEXT_OFF));
        }
        let empty = Map::new();
        let args = args.unwrap_or(&empty);
        if tool == "room_join" {
            return self.call_join(who, args);
        }
        // SPEC-021-rooms-3 FR-8: a chat on the owner key passes the personal number of its seat as `room`.
        let owner_chat = self.owner_key(who);
        let personal = owner_chat
            .then(|| number_of(args, "room"))
            .flatten()
            .and_then(|p| self.personal_seat(p).map(|(seat, real)| (p, real, seat)));
        let swapped: Map<String, Value>;
        let (who, args, shown) = match (personal, owner_chat) {
            (Some((p, real, seat)), _) => {
                let mut copy = args.clone();
                copy.insert("room".to_owned(), json!(real));
                swapped = copy;
                (seat, &swapped, Some((p, real)))
            }
            (None, true) => {
                let name = who.map_or("owner", |w| w.name.as_str());
                self.note("ROOM_REFUSED", 0, name, tool);
                return Err(with_next(
                    &format!(
                        "DENIED: {} must pass the personal room number that room_join gave it as room in every room call",
                        name
                    ),
                    NEXT_DENIED,
                ));
            }
            (None, false) => match self.member(who) {
                Ok(who) => (who, args, None),
                Err(text) => {
                    self.note(
                        "ROOM_REFUSED",
                        0,
                        who.map_or("-", |w| w.name.as_str()),
                        tool,
                    );
                    return Err(with_next(&text, NEXT_DENIED));
                }
            },
        };
        let reply = self.call_for(&who, tool, args, cancel, resolved).await;
        match shown {
            Some((p, real)) => {
                let (from, to) = (format!("\"room\":{real}"), format!("\"room\":{p}"));
                reply
                    .map(|text| text.replace(&from, &to))
                    .map_err(|text| text.replace(&from, &to))
            }
            None => reply,
        }
    }

    async fn call_for(
        &self,
        who: &Principal,
        tool: &str,
        args: &Map<String, Value>,
        cancel: &CancellationToken,
        resolved: Resolved,
    ) -> Result<String, String> {
        if !TOOLS.contains(&tool) {
            return Err(with_next(
                "INVALID: Empty or too long text, or a wrong value",
                NEXT_CHECK,
            ));
        }
        // FR-9: every call of a holder, wherever it asks, keeps its bookings.
        self.touch(&who.id);
        let Some(number) = number_of(args, "room") else {
            return Err(with_next("INVALID: room must be a room number", NEXT_CHECK));
        };
        if tool == "room_wait" {
            let since = args.get("since").and_then(Value::as_u64);
            return self.call_wait(who, number, since, cancel).await;
        }
        self.call_sync(who, tool, number, args, resolved)
    }
    fn call_join(
        &self,
        who: Option<&Principal>,
        args: &Map<String, Value>,
    ) -> Result<String, String> {
        // SPEC-021-rooms-3 FR-8: a chat on the owner key gets a seat of its own under a personal room number, or
        // comes back under the number it holds.
        let swapped: Map<String, Value>;
        let mut args = args;
        let mut held: Option<u64> = None;
        let mut fresh: Option<u64> = None;
        let mut pre: Option<Principal> = None;
        if self.owner_key(who) {
            if let Some((personal, real, seat)) = number_of(args, "room")
                .and_then(|p| self.personal_seat(p).map(|(seat, real)| (p, real, seat)))
            {
                let mut copy = args.clone();
                copy.insert("room".to_owned(), json!(real));
                swapped = copy;
                args = &swapped;
                held = Some(personal);
                pre = Some(seat);
            } else {
                let mut random = [0u8; 8];
                if getrandom::fill(&mut random).is_ok() {
                    let personal =
                        PERSONAL_MIN + u64::from_le_bytes(random) % (PERSONAL_MAX - PERSONAL_MIN);
                    pre = Some(Principal {
                        id: handle_subject(&personal.to_string()),
                        name: format!("chat-{}", personal % 10_000),
                        read_only: false,
                        legacy: false,
                        oauth: false,
                    });
                    fresh = Some(personal);
                }
            }
        }
        let raw_code = args.get("code").and_then(Value::as_str).unwrap_or_default();
        let (code, label) = split_code(raw_code);
        let coded: Map<String, Value>;
        if args.contains_key("code") {
            let mut copy = args.clone();
            copy.insert("code".to_owned(), json!(code));
            coded = copy;
            args = &coded;
        }
        if fresh.is_some()
            && let Some(seat) = pre.as_mut()
        {
            seat.name = sanitize_label(&label);
        }
        let answer = self.call_join_inner(who, args, pre.as_ref(), fresh.is_some());
        self.flush_invites();
        match (answer, fresh.or(held)) {
            (Ok(text), Some(personal)) => {
                let card = personalize(&text, personal);
                if fresh.is_some() {
                    Ok(format!(
                        "Твоё место: передавай room={personal} во всех вызовах room_* (это твой личный номер, не номер комнаты); с ним же вернёшься через room_join, если потеряешь контекст\n{card}"
                    ))
                } else {
                    Ok(card)
                }
            }
            (other, _) => other,
        }
    }

    /// SPEC-021-rooms-3 FR-6: the hashes of the codes of `room:open` that are still good, with the room they open
    /// and what is left of them. Never a code.
    fn invites_state(inner: &Inner, now: u64) -> Value {
        let list: Vec<Value> = inner
            .invites
            .iter()
            .filter(|i| i.keep && !i.used && i.expires > now && inner.rooms.contains_key(&i.room))
            .map(|i| {
                let target = match &i.target {
                    InviteTarget::Bound(token) => json!({ "kind": "bound", "token": token }),
                    InviteTarget::Coordinator => json!({ "kind": "coordinator" }),
                    InviteTarget::Role(role) => json!({ "kind": "role", "role": role }),
                    InviteTarget::Open(roles) => json!({ "kind": "open", "roles": roles }),
                    InviteTarget::Any {
                        label,
                        taken,
                        limit,
                    } => {
                        json!({ "kind": "any", "label": label, "taken": taken, "limit": limit })
                    }
                };
                json!({ "hash": i.hash, "room": i.room, "expires": i.expires, "target": target })
            })
            .collect();
        json!({ "version": 1, "invites": list })
    }

    /// Keeps the hashes when they changed; a failed write is tried again with the next call.
    fn flush_invites(&self) {
        let mut inner = self.lock();
        let state = Self::invites_state(&inner, now_ms());
        let text = state.to_string();
        if inner.saved_invites != text && self.store.save_invites(&state).is_ok() {
            inner.saved_invites = text;
        }
    }

    fn call_join_inner(
        &self,
        who: Option<&Principal>,
        args: &Map<String, Value>,
        pre: Option<&Principal>,
        fresh: bool,
    ) -> Result<String, String> {
        // FR-1, FR-7: tokens without `full` and `MCP_API_KEY` receive the same `INVITE_INVALID`
        // refusal as an unknown, used or expired code, without touching the roster or invite.
        let Ok(who) = pre.cloned().map_or_else(|| self.member(who), Ok) else {
            let blocked = who.is_some_and(|w| w.legacy || w.read_only);
            let outcome = if blocked {
                "TOKEN_NOT_ALLOWED"
            } else {
                "INVITE_INVALID"
            };
            self.note(
                "ROOM_JOIN",
                0,
                who.map_or("-", |w| w.name.as_str()),
                outcome,
            );
            return Err(if blocked {
                with_next(TOKEN_REFUSAL, NEXT_TOKEN)
            } else {
                with_next(INVITE_REFUSAL, NEXT_INVITE)
            });
        };
        let code_arg = args.get("code").and_then(Value::as_str).unwrap_or_default();
        // FR-7: without `code`, a token already occupying a role in `room` recovers its role card.
        if code_arg.is_empty() {
            if fresh {
                self.note("ROOM_JOIN", 0, &who.name, "INVITE_INVALID");
                return Err(with_next(INVITE_REFUSAL, NEXT_INVITE));
            }
            let Some(room_number) = number_of(args, "room") else {
                self.note("ROOM_JOIN", 0, &who.name, "INVITE_INVALID");
                return Err(with_next(INVITE_REFUSAL, NEXT_INVITE));
            };
            let mut inner = self.lock();
            let now = now_ms();
            self.sweep(&mut inner, now);
            self.sync_revoked(&mut inner, now);
            let actor = inner.subject(&who.id);
            let recovered = inner.rooms.get(&room_number).and_then(|entry| {
                if entry.room.seat_state(actor) != Some(SeatState::Joined) {
                    return None;
                }
                let goal = entry.room.goal(actor).ok()?.to_owned();
                let role = entry.room.seat_role(actor).unwrap_or_default().to_owned();
                let tasks = entry.tasks_json(actor).ok()?;
                let reports: Vec<Value> = entry
                    .room
                    .own_reports(actor)
                    .ok()?
                    .into_iter()
                    .map(|(id, body, offer)| json!({ "id": id.0, "body": body, "offer": offer }))
                    .collect();
                let coordinator = entry.coordinator == actor;
                let next = entry.next_for(actor);
                let card = json!({
                    "room": room_number,
                    "goal": goal,
                    "role": role,
                    "coordinator": coordinator,
                    "tasks": tasks,
                    "reports": reports,
                    "leases": [],
                });
                let mut card = card;
                if let Some(p) = entry.prompt_of(actor, &role) {
                    card["role_prompt"] = json!(p);
                }
                Some((card, next))
            });
            drop(inner);
            return match recovered {
                Some((card, next)) => {
                    self.note("ROOM_JOIN", room_number, &who.name, "rejoin");
                    Ok(with_next(&card.to_string(), &next))
                }
                None => {
                    self.note("ROOM_JOIN", 0, &who.name, "INVITE_INVALID");
                    Err(with_next(INVITE_REFUSAL, NEXT_INVITE))
                }
            };
        }

        let mut inner = self.lock();
        let now = now_ms();
        self.sweep(&mut inner, now);
        self.sync_revoked(&mut inner, now);
        let hash = digest(code_arg);
        let idx = inner.invites.iter().position(|i| {
            i.hash == hash
                && !i.used
                && i.expires > now
                && match &i.target {
                    InviteTarget::Bound(expected) => expected == &who.id,
                    InviteTarget::Coordinator
                    | InviteTarget::Role(_)
                    | InviteTarget::Open(_)
                    | InviteTarget::Any { .. } => true,
                }
        });
        let Some(idx) = idx else {
            drop(inner);
            self.note("ROOM_JOIN", 0, &who.name, "INVITE_INVALID");
            return Err(with_next(INVITE_REFUSAL, NEXT_INVITE));
        };
        let room_number = inner.invites[idx].room;
        let target = inner.invites[idx].target.clone();
        let actor = inner.subject(&who.id);
        if !inner.rooms.contains_key(&room_number) {
            inner.invites[idx].used = true;
            drop(inner);
            self.note("ROOM_JOIN", 0, &who.name, "INVITE_INVALID");
            return Err(with_next(INVITE_REFUSAL, NEXT_INVITE));
        }
        let (bound, joined, coordinator, next, already, role) = {
            let entry = inner.rooms.get_mut(&room_number).expect("room checked");
            let seat_name = if fresh {
                unique_name(entry.members.values().map(|m| m.name.as_str()), &who.name)
            } else {
                who.name.clone()
            };
            // A token that sits in the room already keeps its seat when it uses the shared code again.
            let already = matches!(target, InviteTarget::Open(_) | InviteTarget::Any { .. })
                && entry.room.seat_state(actor) == Some(SeatState::Joined);
            let target = match target {
                InviteTarget::Open(left) if !already => {
                    left.first().map_or(InviteTarget::Open(Vec::new()), |role| {
                        InviteTarget::Role(role.clone())
                    })
                }
                InviteTarget::Any {
                    label,
                    taken,
                    limit,
                } if !already => {
                    if limit.is_some_and(|l| taken >= l) {
                        InviteTarget::Open(Vec::new())
                    } else {
                        InviteTarget::Role(format!("{label} {}", taken + 1))
                    }
                }
                other => other,
            };
            let (bound, outcome) = match target {
                InviteTarget::Open(_) | InviteTarget::Any { .. } if already => (false, Ok(())),
                InviteTarget::Open(_) | InviteTarget::Any { .. } => (false, Err(Error::Denied)),
                InviteTarget::Bound(_) => (false, entry.room.join(actor)),
                InviteTarget::Coordinator => {
                    let res = entry.room.bind_coordinator(OWNER, actor);
                    if res.is_ok() {
                        entry.coordinator = actor;
                        let id = entry.take_member_id();
                        entry.members.insert(
                            actor,
                            Member {
                                token: who.id.clone(),
                                name: seat_name.clone(),
                                id,
                            },
                        );
                    }
                    (true, res)
                }
                InviteTarget::Role(role) => {
                    let res = if entry.room.seat_state(actor).is_none()
                        && entry.room.seat_count() >= AGENTS
                    {
                        Err(Error::Limit)
                    } else {
                        entry.room.bind_role(OWNER, actor, &role)
                    };
                    if res.is_ok() {
                        let id = entry.take_member_id();
                        entry.members.insert(
                            actor,
                            Member {
                                token: who.id.clone(),
                                name: seat_name.clone(),
                                id,
                            },
                        );
                    }
                    (true, res)
                }
            };
            let joined = outcome.and_then(|()| entry.room.goal(actor).map(str::to_owned));
            if joined.is_ok() {
                entry.touched = now;
                entry.empty_waits.remove(&actor);
            }
            let next = entry.next_for(actor);
            (
                bound,
                joined,
                entry.coordinator == actor,
                next,
                already,
                entry.room.seat_role(actor).unwrap_or_default().to_owned(),
            )
        };
        if joined.is_ok() {
            let invite = &mut inner.invites[idx];
            match &mut invite.target {
                InviteTarget::Open(left) => {
                    if !already && !left.is_empty() {
                        left.remove(0);
                    }
                    let empty = left.is_empty();
                    invite.used = empty;
                }
                InviteTarget::Any { taken, limit, .. } => {
                    if !already {
                        *taken += 1;
                    }
                    invite.used = limit.is_some_and(|l| *taken >= l);
                }
                _ => invite.used = true,
            }
        }
        let role_prompt = inner
            .entry(room_number)
            .ok()
            .and_then(|e| e.prompt_of(actor, &role));
        let saved = joined.is_err() || self.keep(&inner, room_number, &who.name);
        drop(inner);
        match joined {
            Ok(goal) => {
                if bound {
                    self.note("ROOM_BIND", room_number, &who.name, "ok");
                }
                self.note("ROOM_JOIN", room_number, &who.name, "ok");
                let mut answer = json!({ "room": room_number, "goal": goal, "coordinator": coordinator, "role": role });
                if let Some(p) = role_prompt {
                    answer["role_prompt"] = json!(p);
                }
                if !saved {
                    answer["warning"] = json!(UNSAVED);
                }
                Ok(with_next(&answer.to_string(), &next))
            }
            Err(e) => {
                let (code, message) = words(e);
                if bound {
                    self.note("ROOM_BIND", room_number, &who.name, code);
                }
                self.note("ROOM_JOIN", room_number, &who.name, code);
                Err(with_next(
                    &format!("{code}: {message}"),
                    refusal_next(e, None),
                ))
            }
        }
    }

    fn call_sync(
        &self,
        who: &Principal,
        tool: &str,
        number: u64,
        args: &Map<String, Value>,
        resolved: Resolved,
    ) -> Result<String, String> {
        let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
        let mut inner = self.lock();
        let now = now_ms();
        self.sweep(&mut inner, now);
        self.sync_revoked(&mut inner, now);
        let all = Self::all_leases(&inner);
        let actor = inner.subject(&who.id);
        let Some(entry) = inner.rooms.get_mut(&number) else {
            let was_member = inner
                .closed_members
                .get(&number)
                .is_some_and(|members| members.contains(&actor));
            drop(inner);
            let (err, next) = if was_member {
                (Error::Closed, NEXT_CLOSED)
            } else {
                (Error::Denied, NEXT_DENIED)
            };
            let (code, message) = words(err);
            if tool != "room_board" {
                self.note(
                    &format!("ROOM_{}", tool[5..].to_ascii_uppercase()),
                    number,
                    &who.name,
                    code,
                );
            }
            return Err(with_next(&format!("{code}: {message}"), next));
        };
        let mut notify = false;
        let mut job: Option<CheckJob> = None;
        let answer = match tool {
            "room_board" => entry.room.goal(actor).map(str::to_owned).and_then(|goal| {
                let tasks = entry.tasks_json(actor)?;
                let mut board = json!({ "room": number, "goal": goal, "tasks": tasks });
                if entry.coordinator == actor {
                    let progress = entry.room.progress(actor)?;
                    board["members"] = entry
                        .members
                        .iter()
                        .filter(|(s, _)| **s != actor)
                        .map(|(s, m)| {
                            let mut tasks: Vec<Value> = progress
                                .iter()
                                .filter(|t| t.recipient == *s)
                                .map(|t| {
                                    let mut row = json!({ "id": t.id.0, "phase": phase(t.phase) });
                                    if let Some(state) = entry.check_state.get(&t.id.0) {
                                        row["check"] = json!(state);
                                    }
                                    if let Some(result) = entry.results.get(&t.id.0) {
                                        row["result"] = json!(result);
                                    }
                                    if let Some(reason) = entry.reasons.get(&t.id.0) {
                                        row["reason"] = json!(reason);
                                    }
                                    if entry.stalled.contains(&t.id.0) {
                                        row["stalled"] = json!(true);
                                    }
                                    row
                                })
                                .collect();
                            tasks.extend(entry.pending.iter().filter(|(_, p)| p.to == s.0).map(
                                |(id, p)| {
                                    let phase = if p.blocked { "blocked" } else { "waiting" };
                                    json!({ "id": id, "phase": phase })
                                },
                            ));
                            json!({
                                "member_id": format!("m{}", m.id),
                                "name": m.name,
                                "role": entry.room.seat_role(*s).unwrap_or_default(),
                                "seat": entry.room.seat_state(*s).map_or("invited", seat),
                                "tasks": tasks,
                            })
                        })
                        .collect();
                }
                if actor == entry.coordinator && !entry.plan.is_empty() {
                    board["plan"] = json!(entry.plan_json());
                }
                Ok(board)
            }),
            "room_assign" if entry.step_blocked(args).is_some() => {
                Err(entry.step_blocked(args).unwrap_or(Error::Invalid))
            }
            "room_assign"
                if args
                    .get("after")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty()) =>
            {
                let res = entry.defer(actor, args, &resolved, &all, number);
                if res.is_ok() {
                    entry.empty_waits.remove(&actor);
                    notify = true;
                }
                res
            }
            "room_assign" => {
                let target = entry.resolve_member(text("to"));
                match (number_of(args, "id"), target) {
                    (Some(id), Ok(target)) => match entry
                        .booking(id, args, &resolved.paths, &all)
                        .and_then(|keys| requested_folder(args, &resolved).map(|f| (keys, f)))
                    {
                        Err(e) => Err(e),
                        Ok((keys, folder)) => {
                            let holder = entry
                                .members
                                .get(&target)
                                .map(|m| m.token.clone())
                                .unwrap_or_default();
                            let res = entry
                                .room
                                .assign(actor, WorkId(id), target, text("brief"))
                                .map(|()| json!({ "ok": true, "id": id }));
                            if res.is_ok() {
                                entry.book(id, &holder, keys, now);
                                entry.step_started(args, id);
                                if let Some(folder) = folder {
                                    entry.scopes.remove(&holder);
                                    entry.folders.insert(holder.clone(), folder);
                                }
                                entry.bump_event(target);
                                let (from, to) = (entry.who(actor), entry.who(target));
                                entry.log("assign", from, to, id, text("brief"), now);
                                entry.empty_waits.remove(&actor);
                                notify = true;
                            }
                            res
                        }
                    },
                    (None, _) => Err(Error::Invalid),
                    (_, Err(error)) => Err(error),
                }
            }
            "room_ack" => match number_of(args, "id") {
                Some(id) => {
                    let res = match entry.come_back(actor, id, &all, now) {
                        Err(e) => Err(e),
                        Ok(came_back) => {
                            let acked = entry
                                .room
                                .ack(actor, WorkId(id))
                                .map(|()| json!({ "ok": true }));
                            if came_back && acked.is_err() {
                                Ok(json!({ "ok": true }))
                            } else {
                                acked
                            }
                        }
                    };
                    if res.is_ok() {
                        entry.empty_waits.remove(&actor);
                        let from = entry.who(actor);
                        entry.log("ack", from, String::new(), id, "", now);
                    }
                    res
                }
                None => Err(Error::Invalid),
            },
            "room_report" => match number_of(args, "id") {
                Some(id) => {
                    let before_work: BTreeSet<WorkId> = entry
                        .room
                        .snapshot()
                        .work
                        .into_iter()
                        .map(|w| w.item.id)
                        .collect();
                    let offer = args.get("offer").and_then(Value::as_str);
                    let res = entry
                        .room
                        .submit(actor, WorkId(id), text("body"), offer)
                        .map(|()| json!({ "ok": true }));
                    if res.is_ok() {
                        entry.release_work(id);
                        let from = entry.who(actor);
                        entry.log("report", from, String::new(), id, text("body"), now);
                        let from_body = text("body").lines().next().and_then(|l| {
                            let low = l.trim().to_ascii_lowercase();
                            low.strip_prefix("status:").map(|s| s.trim().to_owned())
                        });
                        let status = if text("status").is_empty() {
                            from_body.unwrap_or_default()
                        } else {
                            text("status").to_owned()
                        };
                        let status = status.as_str();
                        if status == "done" || status == "failed" {
                            entry.results.insert(id, status.to_owned());
                            entry.step_reported(id, status);
                            let reason = text("reason").trim();
                            if status == "failed" && !reason.is_empty() {
                                entry.reasons.insert(id, reason.chars().take(300).collect());
                            }
                            if status == "done" && entry.room.accept(OWNER, WorkId(id)).is_ok() {
                                entry.settle();
                            }
                        }
                        entry.empty_waits.remove(&actor);
                        entry.bump_event(entry.coordinator);
                        for w in entry.room.snapshot().work {
                            if !before_work.contains(&w.item.id) {
                                entry.bump_event(w.recipient);
                            }
                        }
                        notify = true;
                        if !entry.checks.is_empty() {
                            entry.check_state.insert(id, "running".to_owned());
                            job = Some(CheckJob {
                                room: number,
                                id,
                                commands: entry.checks.clone(),
                                folder: entry.folders.get(&who.id).cloned(),
                            });
                        }
                    }
                    res
                }
                None => Err(Error::Invalid),
            },
            "room_plan" => {
                if actor != entry.coordinator {
                    Err(Error::Denied)
                } else if entry.plan.iter().any(|s| s.state != "todo") {
                    Err(Error::Conflict)
                } else if let Some(steps) = args
                    .get("steps")
                    .and_then(Value::as_array)
                    .and_then(|rows| parse_plan(rows.as_slice()))
                {
                    let count = steps.len();
                    entry.plan = steps;
                    entry.empty_waits.remove(&actor);
                    notify = true;
                    Ok(json!({ "ok": true, "steps": count }))
                } else {
                    Err(Error::Invalid)
                }
            }
            "room_say" => {
                let line = text("text");
                if line.trim().is_empty() || line.len() > SAY_MAX {
                    Err(Error::Invalid)
                } else if entry.room.seat_state(actor) != Some(SeatState::Joined) {
                    Err(Error::Denied)
                } else {
                    let from = entry.who(actor);
                    entry.log("member", from, "owner".to_owned(), 0, line, now);
                    entry.empty_waits.remove(&actor);
                    Ok(json!({ "ok": true }))
                }
            }
            _ => Err(Error::Invalid),
        };
        let next = entry.next_for(actor);
        let changed = answer.is_ok() && tool != "room_board";
        if changed && let Some(entry) = inner.rooms.get_mut(&number) {
            entry.touched = now;
        }
        let saved = !changed || self.keep(&inner, number, &who.name);
        drop(inner);
        if notify {
            self.changed();
        }
        if let Some(job) = job {
            self.start_check(job);
        }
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
                Ok(with_next(&value.to_string(), &next))
            }
            Err(e) => {
                let (code, message) = words(e);
                self.note(
                    &format!("ROOM_{}", tool[5..].to_ascii_uppercase()),
                    number,
                    &who.name,
                    code,
                );
                Err(with_next(
                    &format!("{code}: {message}"),
                    refusal_next(e, Some(&next)),
                ))
            }
        }
    }

    /// SPEC-021-rooms-2 FR-6: waits for an event in `number` without busy polling.
    async fn call_wait(
        &self,
        who: &Principal,
        number: u64,
        since: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let deadline = tokio::time::Instant::now() + self.pulse_for(who, number);
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if !self.alive(who) {
                self.note("ROOM_WAIT", number, &who.name, "DENIED");
                return Err(with_next("DENIED: Not allowed in this room", NEXT_DENIED));
            }
            {
                let mut inner = self.lock();
                let now = now_ms();
                self.sweep(&mut inner, now);
                self.sync_revoked(&mut inner, now);
                let actor = inner.subject(&who.id);
                let Some(entry) = inner.rooms.get_mut(&number) else {
                    let was_member = inner
                        .closed_members
                        .get(&number)
                        .is_some_and(|members| members.contains(&actor));
                    drop(inner);
                    let (err, next) = if was_member {
                        (Error::Closed, NEXT_CLOSED)
                    } else {
                        (Error::Denied, NEXT_DENIED)
                    };
                    let (code, message) = words(err);
                    self.note("ROOM_WAIT", number, &who.name, code);
                    return Err(with_next(&format!("{code}: {message}"), next));
                };
                if entry.room.seat_state(actor) != Some(SeatState::Joined) {
                    drop(inner);
                    let (code, message) = words(Error::Denied);
                    self.note("ROOM_WAIT", number, &who.name, code);
                    return Err(with_next(&format!("{code}: {message}"), NEXT_DENIED));
                }
                let baseline =
                    since.unwrap_or_else(|| entry.seen_seq.get(&actor).copied().unwrap_or(0));
                let latest = entry.member_events.get(&actor).copied().unwrap_or(0);
                if latest > baseline {
                    entry.seen_seq.insert(actor, latest);
                    entry.empty_waits.remove(&actor);
                    let tasks = entry.tasks_json(actor).unwrap_or_default();
                    let messages = entry.take_messages(actor);
                    let next = if messages.is_empty() {
                        entry.next_for(actor)
                    } else {
                        NEXT_OWNER_MSG.to_owned()
                    };
                    let saved = self.keep(&inner, number, &who.name);
                    drop(inner);
                    self.note("ROOM_WAIT", number, &who.name, "event");
                    let mut out = json!({
                        "room": number,
                        "status": "event",
                        "seq": latest,
                        "tasks": tasks,
                    });
                    if !messages.is_empty() {
                        out["messages"] = json!(messages);
                    }
                    if !saved {
                        out["warning"] = json!(UNSAVED);
                    }
                    return Ok(with_next(&out.to_string(), &next));
                }
            }

            if tokio::time::Instant::now() >= deadline {
                return self.finish_empty_wait(who, number);
            }

            tokio::select! {
                () = &mut notified => continue,
                () = tokio::time::sleep_until(deadline) => {
                    return self.finish_empty_wait(who, number);
                }
                () = cancel.cancelled() => {
                    self.reset_idle(who, number);
                    self.note("ROOM_WAIT", number, &who.name, "CANCELLED");
                    return Err(with_next("DENIED: Wait cancelled", NEXT_DENIED));
                }
            }
        }
    }

    /// The length of this ``room_wait`` pulse: it grows with the empty pulses the seat has had in a row. The first empty
    /// pulse starts the idle clock of the seat.
    fn pulse_for(&self, who: &Principal, number: u64) -> Duration {
        let mut inner = self.lock();
        let actor = inner.subject(&who.id);
        let count = inner
            .rooms
            .get_mut(&number)
            .filter(|entry| entry.room.seat_state(actor) == Some(SeatState::Joined))
            .map_or(0, |entry| {
                entry
                    .empty_waits
                    .entry(actor)
                    .or_insert((0, std::time::Instant::now()))
                    .0
            });
        wait_pulse(count)
    }

    /// A caller that went away (its connection dropped) starts again with the short pulse.
    fn reset_idle(&self, who: &Principal, number: u64) {
        let mut inner = self.lock();
        let actor = inner.subject(&who.id);
        if let Some(entry) = inner.rooms.get_mut(&number) {
            entry.empty_waits.remove(&actor);
        }
    }

    fn finish_empty_wait(&self, who: &Principal, number: u64) -> Result<String, String> {
        if !self.alive(who) {
            self.note("ROOM_WAIT", number, &who.name, "DENIED");
            return Err(with_next("DENIED: Not allowed in this room", NEXT_DENIED));
        }
        let mut inner = self.lock();
        let now = now_ms();
        self.sweep(&mut inner, now);
        self.sync_revoked(&mut inner, now);
        let actor = inner.subject(&who.id);
        let Some(entry) = inner.rooms.get_mut(&number) else {
            let was_member = inner
                .closed_members
                .get(&number)
                .is_some_and(|members| members.contains(&actor));
            drop(inner);
            let (err, next) = if was_member {
                (Error::Closed, NEXT_CLOSED)
            } else {
                (Error::Denied, NEXT_DENIED)
            };
            let (code, message) = words(err);
            self.note("ROOM_WAIT", number, &who.name, code);
            return Err(with_next(&format!("{code}: {message}"), next));
        };
        if entry.room.seat_state(actor) != Some(SeatState::Joined) {
            drop(inner);
            let (code, message) = words(Error::Denied);
            self.note("ROOM_WAIT", number, &who.name, code);
            return Err(with_next(&format!("{code}: {message}"), NEXT_DENIED));
        }
        let (count, idle) = {
            let slot = entry
                .empty_waits
                .entry(actor)
                .or_insert((0, std::time::Instant::now()));
            slot.0 += 1;
            (slot.0, slot.1.elapsed())
        };
        let seq = entry.member_events.get(&actor).copied().unwrap_or(0);
        let (status, next) = if idle >= park_idle() {
            entry.empty_waits.remove(&actor);
            ("park_limit", NEXT_PARK_LIMIT)
        } else {
            ("keepalive", NEXT_KEEPALIVE)
        };
        drop(inner);
        self.note("ROOM_WAIT", number, &who.name, status);
        let out = json!({
            "room": number,
            "status": status,
            "seq": seq,
            "empty_waits": count,
        });
        Ok(with_next(&out.to_string(), next))
    }

    /// A live named or OAuth token with the full right, for the owner's explicit choices: `(id, name)`.
    fn token(&self, id: &str) -> Option<(String, String)> {
        self.access
            .named(id)
            .filter(|(_, full, _)| *full)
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
        let answer = self.owner_inner(frame);
        self.flush_invites();
        answer
    }

    fn owner_inner(&self, frame: &Value) -> Value {
        let kind = frame["type"].as_str().unwrap_or_default();
        let text = |key: &str| frame[key].as_str().unwrap_or_default();
        let room = frame["room"].as_u64().unwrap_or(0);
        let id = frame["id"].as_u64().filter(|n| *n > 0);
        let mut inner = self.lock();
        let now = now_ms();
        self.sweep(&mut inner, now);
        self.sync_revoked(&mut inner, now);
        let mut notify = false;
        let mut answer = match kind {
            "room:list" => {
                let rooms: Vec<Value> = inner
                    .rooms
                    .iter()
                    .filter_map(|(number, entry)| {
                        let view = entry.room.overview(OWNER).ok()?;
                        let name = |s: Subject| {
                            if s == UNBOUND_COORDINATOR {
                                String::new()
                            } else {
                                entry
                                    .members
                                    .get(&s)
                                    .map_or("?".to_owned(), |m| m.name.clone())
                            }
                        };
                        let mut card = json!({
                            "room": number,
                            "goal": entry.goal,
                            "closed": view.closed,
                            "grants": crate::grant::shown(&entry.grants),
                            "plan": entry.plan_json(),
                            "members": view.members.iter().map(|m| json!({
                                "name": name(m.subject),
                                "token": entry.members.get(&m.subject).map(|x| x.token.clone()),
                                "role": entry.members.get(&m.subject).and_then(|x| entry.seat_roles.get(&x.token)).cloned().unwrap_or_else(|| m.role.to_string()),
                                "wait": entry.members.get(&m.subject).and_then(|x| entry.waits.get(&x.token)).copied().unwrap_or(WAIT_DEFAULT_SECS),
                                "state": seat(m.state),
                            })).collect::<Vec<_>>(),
                            "more": inner.invites.iter().any(|i| i.room == *number && !i.used && i.expires > now && matches!(i.target, InviteTarget::Any { .. })), "free": inner.invites.iter().filter(|i| i.room == *number && !i.used && i.expires > now).flat_map(|i| match &i.target {
                                InviteTarget::Open(left) => left.clone(),
                                InviteTarget::Role(role) => vec![role.clone()],
                                _ => Vec::new(),
                            }).collect::<Vec<_>>(),
                            "tasks": view.tasks.iter().map(|t| json!({ "id": t.id.0, "to": name(t.recipient), "phase": phase(t.phase), "check": entry.check_state.get(&t.id.0), "result": entry.results.get(&t.id.0), "reason": entry.reasons.get(&t.id.0) })).collect::<Vec<_>>(),
                            "handoffs": view.handoffs.iter().map(|h| json!({
                                "next": h.next.0, "source": h.source.0, "to": name(h.to),
                                "state": grant(h.state),
                            })).collect::<Vec<_>>(),
                        });
                        if self.subagents.load(Ordering::Relaxed) {
                            card["spend"] = crate::spend::shown(&entry.spend);
                            let id = card["room"].as_u64().unwrap_or(0);
                            if let Some(workers) = self.workers_shown.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
                                card["workers"] = workers.clone();
                            }
                            card["advisor"] = json!(entry.advisor);
                        }
                        Some(card)
                    })
                    .collect();
                json!({
                    "ok": true,
                    "rooms": rooms,
                    "advisor_mode": if self.advisor_off.load(Ordering::Relaxed) {
                        "off"
                    } else if self.advisor_confirm.load(Ordering::Relaxed) {
                        "confirm"
                    } else {
                        "allowed"
                    }
                })
            }
            "room:open" => {
                let auto_accept = frame.get("auto_accept").and_then(Value::as_bool) == Some(true);
                let checks = match parse_checks(frame.get("checks")) {
                    Ok(checks) => checks,
                    Err(err) => return self.finish_owner(inner, kind, room, err, false),
                };
                let roles = match parse_open_roles(frame.get("roles")) {
                    Ok(roles) => roles,
                    Err(err) => return self.finish_owner(inner, kind, room, err, false),
                };
                if inner.rooms.len() >= ROOMS {
                    fail("LIMIT", "Too many rooms are open")
                } else {
                    let chosen = match frame.get("coordinator") {
                        None | Some(Value::Null) => Ok(None),
                        Some(v) => v.as_str().and_then(|id| self.token(id)).map(Some).ok_or_else(
                            || {
                                fail(
                                    "INVALID",
                                    "The coordinator must be a live access token with the full right",
                                )
                            },
                        ),
                    };
                    match chosen {
                        Err(err) => err,
                        Ok(chosen) => {
                            let (coord_subject, members, coord_target) = match chosen {
                                Some((token, name)) => {
                                    let s = inner.subject(&token);
                                    (
                                        s,
                                        BTreeMap::from([(
                                            s,
                                            Member {
                                                token: token.clone(),
                                                name,
                                                id: 1,
                                            },
                                        )]),
                                        InviteTarget::Bound(token),
                                    )
                                }
                                None => (
                                    UNBOUND_COORDINATOR,
                                    BTreeMap::new(),
                                    InviteTarget::Coordinator,
                                ),
                            };
                            let goal_text = match text("goal").trim() {
                                "" => room_name(inner.next_room + 1, text("lang")),
                                named => named.to_owned(),
                            };
                            match Room::open(OWNER, coord_subject, &goal_text) {
                                Err(e) => model(e),
                                Ok(built) => {
                                    let number = inner.next_room + 1;
                                    let coord_inv = inner.make_invite(
                                        number,
                                        coord_target,
                                        now,
                                        OPEN_INVITE_MS,
                                    );
                                    let mut role_items = Vec::with_capacity(roles.len());
                                    let mut all_ok = coord_inv.is_some();
                                    let shared =
                                        frame.get("shared").and_then(Value::as_bool) == Some(true);
                                    let seats = frame
                                        .get("seats")
                                        .and_then(Value::as_u64)
                                        .filter(|n| *n > 0);
                                    let mut members_item = Value::Null;
                                    if shared {
                                        let target = if roles.is_empty() {
                                            InviteTarget::Any {
                                                label: member_label(text("lang")).to_owned(),
                                                taken: 0,
                                                limit: seats,
                                            }
                                        } else {
                                            InviteTarget::Open(roles.clone())
                                        };
                                        match inner.make_invite(number, target, now, OPEN_INVITE_MS)
                                        {
                                            Some((c, mins)) => {
                                                members_item = json!({
                                                    "code": c,
                                                    "phrase": members_phrase(&c, text("lang")),
                                                    "seats": if roles.is_empty() { Value::Null } else { json!(roles) },
                                                    "limit": if roles.is_empty() { json!(seats) } else { json!(roles.len()) },
                                                    "expires_in_minutes": mins,
                                                });
                                            }
                                            None => all_ok = false,
                                        }
                                    }
                                    for role in roles.iter().filter(|_| !shared) {
                                        if let Some((c, mins)) = inner.make_invite(
                                            number,
                                            InviteTarget::Role(role.clone()),
                                            now,
                                            OPEN_INVITE_MS,
                                        ) {
                                            let p = phrase_for(&c, role, text("lang"));
                                            role_items.push(json!({
                                                "role": role,
                                                "code": c,
                                                "phrase": p,
                                                "expires_in_minutes": mins,
                                            }));
                                        } else {
                                            all_ok = false;
                                            break;
                                        }
                                    }
                                    if let (true, Some((code, mins))) = (all_ok, coord_inv) {
                                        inner.next_room = number;
                                        inner.rooms.insert(
                                            number,
                                            Entry {
                                                room: built,
                                                goal: goal_text.clone(),
                                                coordinator: coord_subject,
                                                next_member: members.len() as u64 + 1,
                                                leases: Vec::new(),
                                                task_paths: BTreeMap::new(),
                                                stalled: BTreeSet::new(),
                                                last_call: BTreeMap::new(),
                                                folders: BTreeMap::new(),
                                                waits: BTreeMap::new(),
                                                roles: BTreeMap::new(),
                                                seat_roles: BTreeMap::new(),
                                                plan: Vec::new(),
                                                scopes: BTreeMap::new(),
                                                pending: BTreeMap::new(),
                                                members,
                                                touched: now,
                                                seq: 0,
                                                member_events: BTreeMap::new(),
                                                feed: Vec::new(),
                                                feed_seq: 0,
                                                results: BTreeMap::new(),
                                                reasons: BTreeMap::new(),
                                                owner_msgs: Vec::new(),
                                                seen_seq: BTreeMap::new(),
                                                empty_waits: BTreeMap::new(),
                                                checks,
                                                auto_accept,
                                                check_state: BTreeMap::new(),
                                                spend: Ledger::default(),
                                                advisor: false,
                                                grants: mcp_terminal_core::grant::Grants::default(),
                                            },
                                        );
                                        let phrase = phrase_for(&code, "coordinator", text("lang"));
                                        json!({
                                            "ok": true,
                                            "room": number,
                                            "code": code,
                                            "phrase": phrase,
                                            "expires_in_minutes": mins,
                                            "roles": role_items,
                                            "members": members_item,
                                        })
                                    } else {
                                        inner.invites.retain(|i| i.room != number);
                                        fail("FAILED", "No random numbers for the invitation")
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "room:invite" => {
                let role = text("role").trim().to_owned();
                if role.is_empty() || role == "coordinator" || role.chars().count() > ROLE {
                    fail("INVALID", "Pick another role")
                } else {
                    let pending = inner.pending_role_invites(room, now);
                    match frame.get("token") {
                        None | Some(Value::Null) => match inner.rooms.get(&room) {
                            None => fail("NOT_FOUND", "No such room"),
                            Some(entry) if entry.room.seat_count() + pending >= AGENTS => {
                                fail("LIMIT", "The room has 64 agents already")
                            }
                            Some(_) => {
                                match inner.make_invite(
                                    room,
                                    InviteTarget::Role(role.clone()),
                                    now,
                                    INVITE_MS,
                                ) {
                                    Some((code, mins)) => {
                                        let phrase = phrase_for(&code, &role, text("lang"));
                                        json!({
                                            "ok": true,
                                            "room": room,
                                            "role": role,
                                            "code": code,
                                            "phrase": phrase,
                                            "expires_in_minutes": mins,
                                        })
                                    }
                                    None => fail("FAILED", "No random numbers for the invitation"),
                                }
                            }
                        },
                        Some(v) => {
                            let Some((token, name)) = v.as_str().and_then(|id| self.token(id))
                            else {
                                return self.finish_owner(
                                    inner,
                                    kind,
                                    room,
                                    fail(
                                        "INVALID",
                                        "The member must be a live access token with the full right",
                                    ),
                                    false,
                                );
                            };
                            let subject = inner.subject(&token);
                            let invited = match inner.entry(room) {
                                Err(_) => Err(fail("NOT_FOUND", "No such room")),
                                Ok(entry)
                                    if !entry.members.contains_key(&subject)
                                        && entry.room.seat_count() + pending >= AGENTS =>
                                {
                                    Err(fail("LIMIT", "The room has 64 agents already"))
                                }
                                Ok(entry) => entry
                                    .room
                                    .invite(OWNER, subject, &role)
                                    .map(|()| {
                                        let id = entry.take_member_id();
                                        entry.members.insert(
                                            subject,
                                            Member {
                                                token: token.clone(),
                                                name,
                                                id,
                                            },
                                        );
                                        subject
                                    })
                                    .map_err(model),
                            };
                            match invited {
                                Err(value) => value,
                                Ok(_) => {
                                    match inner.make_invite(
                                        room,
                                        InviteTarget::Bound(token),
                                        now,
                                        INVITE_MS,
                                    ) {
                                        Some((code, mins)) => {
                                            let phrase = phrase_for(&code, &role, text("lang"));
                                            json!({
                                                "ok": true,
                                                "room": room,
                                                "role": role,
                                                "code": code,
                                                "phrase": phrase,
                                                "expires_in_minutes": mins,
                                            })
                                        }
                                        None => {
                                            fail("FAILED", "No random numbers for the invitation")
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "room:step" => match inner.entry(room) {
                Ok(entry) => {
                    let id = frame["id"].as_u64().unwrap_or(0);
                    let line = text("text").trim().to_owned();
                    let to = text("to").trim().to_owned();
                    match entry.plan.iter_mut().find(|s| s.n == id) {
                        None => fail("NOT_FOUND", "No such step"),
                        Some(step) if step.state == "doing" || step.state == "done" => {
                            fail("CONFLICT", "The step has started")
                        }
                        Some(_)
                            if line.is_empty()
                                || line.chars().count() > STEP_TEXT_MAX
                                || to.chars().count() > 64 =>
                        {
                            fail("INVALID", "The text is empty or longer than 300 signs")
                        }
                        Some(step) => {
                            step.text = line;
                            if step.state == "failed" {
                                step.state = "todo".to_owned();
                                step.returns = 0;
                            }
                            step.to = to;
                            json!({ "ok": true, "room": room })
                        }
                    }
                }
                Err(_) => fail("NOT_FOUND", "No such room"),
            },
            "room:seat" => match inner.entry(room) {
                Ok(entry) => match entry.resolve_member(text("to")) {
                    Ok(target) => {
                        let role = text("role").trim().to_owned();
                        let known = role.is_empty()
                            || entry.roles.contains_key(&role)
                            || BUILTIN_ROLES.iter().any(|(n, _)| *n == role);
                        let in_work = entry.room.inbox(target).is_ok_and(|items| {
                            items
                                .iter()
                                .any(|i| matches!(i.phase, Phase::Assigned | Phase::Received))
                        });
                        let token = entry.members.get(&target).map(|m| m.token.clone());
                        match token {
                            _ if !known => fail("INVALID", "No such role"),
                            _ if in_work => fail("CONFLICT", "The agent has a task in work"),
                            None => fail("NOT_FOUND", "No such member"),
                            Some(token) => {
                                if role.is_empty() {
                                    entry.seat_roles.remove(&token);
                                } else {
                                    entry.seat_roles.insert(token, role);
                                }
                                json!({ "ok": true, "room": room })
                            }
                        }
                    }
                    Err(e) => model(e),
                },
                Err(_) => fail("NOT_FOUND", "No such room"),
            },
            "room:roles" => match inner.entry(room) {
                Ok(entry) => json!({ "ok": true, "room": room, "roles": roles_json(&entry.roles) }),
                Err(_) => fail("NOT_FOUND", "No such room"),
            },
            "room:role" => match inner.entry(room) {
                Ok(entry) => {
                    let name = text("name").trim().to_owned();
                    let prompt = text("prompt").to_owned();
                    let known = BUILTIN_ROLES
                        .iter()
                        .any(|(n, _)| n.eq_ignore_ascii_case(&name));
                    if name.is_empty()
                        || name.chars().count() > ROLE_NAME_MAX
                        || known
                        || prompt.chars().count() > ROLE_PROMPT_MAX
                    {
                        fail(
                            "INVALID",
                            "The name is empty, too long or a built-in one, or the prompt is longer than 4000 signs",
                        )
                    } else if prompt.trim().is_empty() {
                        entry.roles.remove(&name);
                        json!({ "ok": true, "room": room, "roles": roles_json(&entry.roles) })
                    } else if !entry.roles.contains_key(&name) && entry.roles.len() >= ROLES_MAX {
                        fail("LIMIT", "There are already 20 roles of the owner")
                    } else {
                        entry.roles.insert(name, prompt);
                        json!({ "ok": true, "room": room, "roles": roles_json(&entry.roles) })
                    }
                }
                Err(_) => fail("NOT_FOUND", "No such room"),
            },
            "room:advisor" | "room:advisor_mode" if !self.subagents.load(Ordering::Relaxed) => {
                fail("OFF", "Subagents are off (SUBAGENTS=off)")
            }
            "room:advisor_mode" => match frame.get("mode").and_then(Value::as_str) {
                Some(mode @ ("allowed" | "confirm" | "off")) => {
                    self.advisor_off.store(mode == "off", Ordering::Relaxed);
                    self.advisor_confirm
                        .store(mode == "confirm", Ordering::Relaxed);
                    if mode == "off" {
                        self.interrupt_advisor();
                    }
                    json!({ "ok": true, "mode": mode })
                }
                _ => fail("INVALID", "The mode is allowed, confirm or off"),
            },
            "room:advisor" => match (
                inner.entry(room),
                frame.get("grant").and_then(Value::as_bool),
            ) {
                (Ok(entry), Some(grant)) => {
                    entry.advisor = grant;
                    notify = true;
                    json!({ "ok": true, "room": room, "advisor": grant })
                }
                (Ok(_), None) => fail("INVALID", "grant is true or false"),
                (Err(_), _) => fail("NOT_FOUND", "No such room"),
            },

            "room:limits" if !self.subagents.load(Ordering::Relaxed) => {
                fail("OFF", "Subagents are off (SUBAGENTS=off)")
            }
            "room:limits" => match inner.entry(room) {
                Ok(entry) => {
                    if crate::spend::limit(&mut entry.spend, frame) {
                        notify = true;
                        json!({ "ok": true, "room": room, "spend": crate::spend::shown(&entry.spend) })
                    } else {
                        fail(
                            "INVALID",
                            "A limit is a whole number, 0 for no limit; 1 to 8 workers at once",
                        )
                    }
                }
                Err(_) => fail("NOT_FOUND", "No such room"),
            },
            "room:say" => match inner.entry(room) {
                Ok(entry) => {
                    let line = text("text");
                    if line.trim().is_empty() || line.len() > SAY_MAX {
                        fail("INVALID", "The line is empty or longer than 2048 bytes")
                    } else {
                        match entry.resolve_member(text("to")) {
                            Ok(target) => {
                                entry.say(target, line, now);
                                notify = true;
                                json!({ "ok": true, "room": room })
                            }
                            Err(e) => model(e),
                        }
                    }
                }
                Err(_) => fail("NOT_FOUND", "No such room"),
            },
            "room:feed" => match inner.entry(room) {
                Ok(entry) => {
                    let after = frame["after"].as_u64().unwrap_or(0);
                    let rows: Vec<Value> = entry
                        .feed
                        .iter()
                        .filter(|f| f.n > after)
                        .take(200)
                        .map(|f| json!({ "n": f.n, "at": f.at, "kind": f.kind, "from": f.from, "to": f.to, "task": f.task, "text": f.text, "status": entry.results.get(&f.task) }))
                        .collect();
                    json!({ "ok": true, "room": room, "last": entry.feed_seq, "feed": rows })
                }
                Err(_) => fail("NOT_FOUND", "No such room"),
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
                            Ok(Transfer::Delivered) => {
                                entry.bump_event(to);
                                notify = true;
                                json!({ "ok": true, "state": "delivered" })
                            }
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
                    (Ok(entry), Some(subject)) => match entry.room.revoke(OWNER, subject) {
                        Ok(()) => {
                            entry.empty_waits.remove(&subject);
                            if let Some(token) = frame["token"].as_str() {
                                entry.release_holder(token);
                                self.released(token);
                            }
                            entry.settle();
                            notify = true;
                            json!({ "ok": true })
                        }
                        Err(e) => model(e),
                    },
                    (Err(_), _) => fail("NOT_FOUND", "No such room"),
                    _ => fail("INVALID", "token is not in this room"),
                }
            }
            "room:accept" => match (inner.entry(room), id) {
                (Ok(entry), Some(id)) if entry.stalled.contains(&id) => fail(
                    "STALLED",
                    "The holder of this task was away for five minutes; it is not taken until it is back",
                ),
                (Ok(entry), Some(id)) => match entry.room.accept(OWNER, WorkId(id)) {
                    Ok(()) => {
                        entry.settle();
                        entry.bump_event(entry.coordinator);
                        notify = true;
                        json!({ "ok": true })
                    }
                    Err(e) => model(e),
                },
                (Err(_), _) => fail("NOT_FOUND", "No such room"),
                _ => fail("INVALID", "id must be a task number"),
            },
            // FR-4, FR-6, FR-13: a closed or erased room leaves disk, then memory, with its
            // invitations, and wakes any parked `room_wait` immediately.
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
                        if kind == "room:close" {
                            let joined: BTreeSet<Subject> = entry
                                .room
                                .snapshot()
                                .seats
                                .into_iter()
                                .filter(|s| s.state == SeatState::Joined)
                                .map(|s| s.subject)
                                .collect();
                            if !joined.is_empty() {
                                while inner.closed_members.len() >= CLOSED_HISTORY {
                                    if let Some(oldest) =
                                        inner.closed_members.keys().next().copied()
                                    {
                                        inner.closed_members.remove(&oldest);
                                    } else {
                                        break;
                                    }
                                }
                                inner.closed_members.insert(room, joined);
                            }
                        } else {
                            inner.closed_members.remove(&room);
                        }
                        let _ = entry.room.close(OWNER);
                        for member in entry.members.values() {
                            self.released(&member.token);
                        }
                    }
                    inner.invites.retain(|i| i.room != room);
                    inner.stuck.remove(&room);
                    notify = true;
                    json!({ "ok": true, "room": room })
                }
            }
            _ => fail("INVALID", "Unknown room command"),
        };
        let changed = answer["ok"] == true
            && matches!(
                kind,
                "room:open"
                    | "room:invite"
                    | "room:handoff"
                    | "room:cancel"
                    | "room:revoke"
                    | "room:accept"
                    | "room:say"
                    | "room:role"
                    | "room:seat"
                    | "room:step"
                    | "room:limits"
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
        self.finish_owner(inner, kind, room, answer, notify)
    }

    fn finish_owner(
        &self,
        inner: std::sync::MutexGuard<'_, Inner>,
        kind: &str,
        room: u64,
        answer: Value,
        notify: bool,
    ) -> Value {
        drop(inner);
        if notify {
            self.changed();
        }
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
