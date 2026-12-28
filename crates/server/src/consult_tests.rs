//! SPEC-022 AC12, AC13: consultations against the local simulator, on a clock of the test.
use super::sim::{ProviderSim, Reply};
use super::*;
use crate::access::Access;
use crate::room_store::{Loaded, Store};
use mcp_terminal_core::route::PAUSE_MS;
use std::sync::atomic::{AtomicU64, Ordering};

const T: u64 = 1_800_000_000_000;

/// Providers in memory; their keys leave the Credential Manager with the test, passed or not.
struct Desk {
    providers: Providers,
    clock: AtomicU64,
    ids: Vec<&'static str>,
    rooms: Rooms,
    room: u64,
}

/// The rooms of a test are kept nowhere.
struct Nowhere;
impl Store for Nowhere {
    fn load(&self) -> Loaded {
        Loaded {
            rooms: Vec::new(),
            last_room: 0,
            invites: None,
            unreadable: 0,
        }
    }
    fn save(&self, _: u64, _: &Value) -> std::io::Result<()> {
        Ok(())
    }
    fn remove(&self, _: u64) -> std::io::Result<()> {
        Ok(())
    }
    fn save_last(&self, _: u64) -> std::io::Result<()> {
        Ok(())
    }
    fn save_invites(&self, _: &Value) -> std::io::Result<()> {
        Ok(())
    }
}

impl Desk {
    fn new(name: &str) -> Self {
        let tag = format!("consult-{name}-{}", std::process::id());
        let rooms = Rooms::open(Access::off(), true, Box::new(Nowhere));
        rooms.set_subagents(true);
        let opened = rooms.command(&json!({ "type": "room:open", "goal": "g", "shared": true }));
        assert_eq!(opened["ok"], true, "{opened}");
        Self {
            providers: Providers::open(None, Some(tag)),
            clock: AtomicU64::new(T),
            ids: Vec::new(),
            room: opened["room"].as_u64().unwrap(),
            rooms,
        }
    }
    fn give(&mut self, id: &'static str, url: &str, models: Value, rpm: u32) {
        let answer = self.providers.command(&json!({
            "type": "provider:set", "id": id, "base_url": url, "models": models,
            "key": format!("sk-{id}"), "rpm": rpm
        }));
        assert_eq!(answer["ok"], true, "{answer}");
        self.ids.push(id);
    }
    async fn ask(&self, want: &Want) -> Result<Answer, Refused> {
        self.ask_within(want, Duration::from_secs(30)).await
    }
    async fn ask_within(&self, want: &Want, whole: Duration) -> Result<Answer, Refused> {
        let now = || self.clock.load(Ordering::SeqCst);
        let payer = Payer {
            rooms: &self.rooms,
            room: self.room,
            worker: None,
        };
        consult(&self.providers, &payer, want, "the task", &now, whole).await
    }
    fn limits(&self, mut limits: Value) {
        limits["type"] = json!("room:limits");
        limits["room"] = json!(self.room);
        let answer = self.rooms.command(&limits);
        assert_eq!(answer["ok"], true, "{answer}");
    }
    /// The calls and the tokens the owner sees on the card of the room.
    fn spent(&self) -> (u64, u64) {
        let listed = self.rooms.command(&json!({ "type": "room:list" }));
        let spend = &listed["rooms"][0]["spend"];
        let n = |key: &str| spend[key].as_u64().expect("a number");
        (n("calls"), n("tokens"))
    }
    fn listed(&self) -> Value {
        self.providers.command(&json!({ "type": "provider:list" }))
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        for id in &self.ids {
            self.providers
                .command(&json!({ "type": "provider:remove", "id": id }));
        }
    }
}

fn models_asked(sim: &ProviderSim) -> Vec<String> {
    sim.requests()
        .iter()
        .map(|b| b["model"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[tokio::test]
async fn a_429_goes_to_the_next_model_at_once_and_the_first_rests_45_seconds() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Status(429)]);
    sim.fallback(Reply::text("fine", 12));
    let mut desk = Desk::new("busy");
    desk.give("s", &sim.url, json!(["a", "b"]), 0);
    let any = Want::default();
    let answer = desk.ask(&any).await.expect("the second model answers");
    assert_eq!(
        (answer.target.model.as_str(), answer.text.as_str()),
        ("b", "fine")
    );
    assert_eq!(answer.tokens, 12);
    desk.clock.store(T + PAUSE_MS - 1, Ordering::SeqCst);
    desk.ask(&any).await.unwrap();
    desk.clock.store(T + PAUSE_MS, Ordering::SeqCst);
    desk.ask(&any).await.unwrap();
    assert_eq!(models_asked(&sim), ["a", "b", "b", "a"]);
    // Exactly the text of the task goes out, with the key of the service.
    assert_eq!(
        sim.requests()[0],
        json!({ "model": "a", "messages": [{ "role": "user", "content": "the task" }] })
    );
    assert_eq!(sim.keys()[0], "Bearer sk-s");
}

#[tokio::test]
async fn three_attempts_and_no_fourth() {
    let sim = ProviderSim::start().await;
    sim.fallback(Reply::Status(500));
    let mut desk = Desk::new("three");
    desk.give("s", &sim.url, json!(["a", "b", "c", "d"]), 0);
    assert_eq!(desk.ask(&Want::default()).await, Err(Refused::NoService));
    assert_eq!(models_asked(&sim), ["a", "b", "c"]);
}

#[tokio::test]
async fn a_service_out_of_money_rests_whole() {
    let (poor, rich) = (ProviderSim::start().await, ProviderSim::start().await);
    poor.fallback(Reply::Refuse {
        status: 429,
        code: "insufficient_quota".into(),
    });
    rich.fallback(Reply::text("fine", 1));
    let mut desk = Desk::new("spent");
    desk.give("poor", &poor.url, json!(["a", "b"]), 0);
    desk.give("rich", &rich.url, json!(["c"]), 0);
    for _ in 0..2 {
        let answer = desk.ask(&Want::default()).await.unwrap();
        assert_eq!(answer.target.service, "rich");
    }
    assert_eq!(poor.count(), 1, "its second model was not asked");
    let only = Want {
        service: Some("poor".into()),
        ..Want::default()
    };
    assert_eq!(desk.ask(&only).await, Err(Refused::Until(T + PAUSE_MS)));
    assert_eq!(poor.count(), 1);
}

#[tokio::test]
async fn a_wrong_key_is_told_to_the_owner_and_costs_one_attempt() {
    let (wrong, good) = (ProviderSim::start().await, ProviderSim::start().await);
    wrong.fallback(Reply::Status(401));
    good.fallback(Reply::text("fine", 1));
    let mut desk = Desk::new("key");
    desk.give("wrong", &wrong.url, json!(["a", "b", "c"]), 0);
    let alone = desk.ask(&Want::default()).await;
    assert_eq!(alone, Err(Refused::NoService));
    desk.give("good", &good.url, json!(["d"]), 0);
    let answer = desk.ask(&Want::default()).await.unwrap();
    assert_eq!(answer.target.service, "good");
    assert_eq!(wrong.count(), 2);
    let listed = desk.listed();
    assert_eq!(listed["providers"][0]["trouble"], "401: check the key");
    assert!(listed["providers"][1].get("trouble").is_none());
    assert!(!desk.providers.for_agents().contains("401"));
    // The owner gives the key again: the hint is gone.
    desk.give("wrong", &wrong.url, json!(["a"]), 0);
    assert!(desk.listed()["providers"][0].get("trouble").is_none());
}

#[tokio::test]
async fn the_third_request_of_a_minute_goes_elsewhere_or_is_told_when() {
    let (small, other) = (ProviderSim::start().await, ProviderSim::start().await);
    small.fallback(Reply::text("small", 1));
    other.fallback(Reply::text("other", 1));
    let mut desk = Desk::new("rpm");
    desk.give("small", &small.url, json!(["a"]), 2);
    for _ in 0..2 {
        assert_eq!(desk.ask(&Want::default()).await.unwrap().text, "small");
    }
    let third = desk.ask(&Want::default()).await;
    assert_eq!(third, Err(Refused::Until(T + 60_000)));
    desk.give("other", &other.url, json!(["b"]), 0);
    assert_eq!(desk.ask(&Want::default()).await.unwrap().text, "other");
    assert_eq!(small.count(), 2);
}

#[tokio::test]
async fn a_second_consultation_is_busy_and_a_dropped_one_frees_the_place() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Slow {
        text: "late".into(),
        tokens: 1,
        millis: 60_000,
    }]);
    sim.fallback(Reply::text("fine", 1));
    let mut desk = Desk::new("place");
    desk.give("s", &sim.url, json!(["a"]), 0);
    let any = Want::default();
    {
        let first = desk.ask(&any);
        tokio::pin!(first);
        while sim.count() == 0 {
            tokio::select! {
                got = &mut first => panic!("the slow one ended: {got:?}"),
                () = tokio::time::sleep(Duration::from_millis(5)) => {}
            }
        }
        assert_eq!(desk.ask(&any).await, Err(Refused::Busy));
        assert_eq!(sim.count(), 1, "nothing went out for the second");
    }
    assert_eq!(desk.ask(&any).await.unwrap().text, "fine");
}

#[tokio::test]
async fn a_request_that_takes_too_long_is_cut() {
    let sim = ProviderSim::start().await;
    sim.fallback(Reply::Slow {
        text: "late".into(),
        tokens: 1,
        millis: 60_000,
    });
    let mut desk = Desk::new("slow");
    desk.give("s", &sim.url, json!(["a"]), 0);
    let got = desk
        .ask_within(&Want::default(), Duration::from_millis(300))
        .await;
    assert_eq!(got, Err(Refused::NoService));
    assert_eq!(WHOLE, Duration::from_secs(120));
}

/// 404 may be the name of one model: the others of the service are asked, and the owner still
/// sees the hint after one of them answered.
#[tokio::test]
async fn a_404_of_one_model_leaves_the_others_and_the_hint_stays() {
    let sim = ProviderSim::start().await;
    sim.script([Reply::Status(404)]);
    sim.fallback(Reply::text("fine", 1));
    let mut desk = Desk::new("missing");
    desk.give("s", &sim.url, json!(["typo", "b"]), 0);
    let answer = desk.ask(&Want::default()).await.expect("b answers");
    assert_eq!(answer.target.model, "b");
    assert_eq!(models_asked(&sim), ["typo", "b"]);
    assert_eq!(
        desk.listed()["providers"][0]["trouble"],
        "404: check the Base URL and the name of the model"
    );
    // A consultation without a refusal takes the hint away.
    desk.ask(&Want::default()).await.unwrap();
    assert!(desk.listed()["providers"][0].get("trouble").is_none());
}

/// AC3: without limits a hundred calls and more than 64,000 tokens pass.
#[tokio::test]
async fn without_limits_a_hundred_calls_pass_and_are_counted() {
    let sim = ProviderSim::start().await;
    sim.fallback(Reply::text("fine", 700));
    let mut desk = Desk::new("free");
    desk.give("s", &sim.url, json!(["a"]), 0);
    for n in 0..101 {
        desk.ask(&Want::default())
            .await
            .unwrap_or_else(|e| panic!("call {n}: {e:?}, the simulator got {}", sim.count()));
    }
    assert_eq!(desk.spent(), (101, 70_700));
    assert_eq!(sim.count(), 101);
}

/// AC3: on a limit nothing goes out, neither a first request nor the next attempt.
#[tokio::test]
async fn over_a_limit_nothing_goes_out() {
    let sim = ProviderSim::start().await;
    sim.fallback(Reply::text("fine", 400));
    let mut desk = Desk::new("limit");
    desk.give("s", &sim.url, json!(["a", "b"]), 0);
    let any = Want::default();
    let over = Err(Refused::Spend(spend::Refusal::Budget));
    desk.limits(json!({ "tokens": 1000 }));
    for _ in 0..3 {
        desk.ask(&any).await.unwrap();
    }
    assert_eq!(desk.ask(&any).await, over);
    assert_eq!(sim.count(), 3);
    desk.limits(json!({ "calls": 5 }));
    desk.ask(&any).await.unwrap();
    // The last call is refused by the provider: the attempt on the second model is over the limit.
    sim.script([Reply::Status(429)]);
    assert_eq!(desk.ask(&any).await, over);
    assert_eq!(desk.ask(&any).await, over);
    assert_eq!(sim.count(), 5);
    assert_eq!(desk.spent(), (5, 1600), "a refusal costs no tokens");
    desk.limits(json!({}));
    desk.ask(&any).await.expect("the owner took the limit away");
}

#[tokio::test]
async fn what_was_not_sent_is_not_a_call_and_a_cut_request_is() {
    let sim = ProviderSim::start().await;
    sim.fallback(Reply::Slow {
        text: "late".into(),
        tokens: 1,
        millis: 60_000,
    });
    let mut desk = Desk::new("cut");
    let any = Want::default();
    assert_eq!(desk.ask(&any).await, Err(Refused::NoService));
    assert_eq!(desk.spent(), (0, 0));
    desk.give("s", &sim.url, json!(["a"]), 0);
    let cut = desk.ask_within(&any, Duration::from_millis(300)).await;
    assert_eq!(cut, Err(Refused::NoService));
    assert_eq!(desk.spent(), (1, estimate("the task")));
    // The one who asked went away.
    let gone = tokio::time::timeout(Duration::from_millis(300), desk.ask(&any)).await;
    assert!(gone.is_err());
    assert_eq!(desk.spent(), (2, 2 * estimate("the task")));
}

/// FR-3: an answer the provider did not count costs the estimate of both texts and meets the limit.
#[tokio::test]
async fn an_uncounted_answer_is_estimated() {
    let sim = ProviderSim::start().await;
    sim.fallback(Reply::text("an answer of some length", 0));
    let mut desk = Desk::new("uncounted");
    desk.give("s", &sim.url, json!(["a"]), 0);
    desk.limits(json!({ "tokens": 8 }));
    let answer = desk.ask(&Want::default()).await.unwrap();
    assert_eq!(answer.tokens, 2 + 6);
    assert_eq!(desk.spent(), (1, 8));
    let over = desk.ask(&Want::default()).await;
    assert_eq!(over, Err(Refused::Spend(spend::Refusal::Budget)));
}

#[tokio::test]
async fn a_closed_room_spends_nothing() {
    let sim = ProviderSim::start().await;
    let mut desk = Desk::new("closed");
    desk.give("s", &sim.url, json!(["a"]), 0);
    desk.rooms
        .command(&json!({ "type": "room:close", "room": desk.room }));
    let got = desk.ask(&Want::default()).await;
    assert_eq!(got, Err(Refused::Spend(spend::Refusal::Stopped)));
    assert_eq!(sim.count(), 0);
}
