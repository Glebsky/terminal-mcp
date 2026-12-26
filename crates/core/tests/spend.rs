//! SPEC-022 AC3 (FR-3): the rules of spending.
use mcp_terminal_core::spend::*;

#[test]
fn without_limits_nothing_is_refused_and_everything_is_counted() {
    let mut l = Ledger::default();
    l.start(1).unwrap();
    for _ in 0..150 {
        l.begin(None).unwrap();
        l.end(None, 1000, 10);
        l.step(1).unwrap();
    }
    assert_eq!(
        l.spent,
        Spent {
            calls: 150,
            tokens: 150_000,
            steps: 150,
            ms: 1500
        }
    );
    assert_eq!(left(l.spent.calls, l.room.calls), None);
}

#[test]
fn calls_on_their_way_count_and_an_unsent_one_is_given_back() {
    let mut l = Ledger::default();
    l.room.calls = 2;
    l.begin(None).unwrap();
    l.begin(None).unwrap();
    assert_eq!(l.begin(None), Err(Refusal::Budget));
    l.cancel(None);
    assert_eq!(left(l.spent.calls, l.room.calls), Some(1));
    l.begin(None).unwrap();
    l.end(None, 5, 1);
    assert_eq!(
        l.begin(None),
        Err(Refusal::Budget),
        "an end gives no call back"
    );
    assert_eq!(l.spent.calls, 2, "a refusal is not a call");
}

#[test]
fn the_tokens_of_a_room_stop_the_next_call() {
    let mut l = Ledger::default();
    l.room.tokens = 1000;
    l.begin(None).unwrap();
    l.end(None, 999, 1);
    l.begin(None).unwrap();
    l.end(None, 400, 1);
    assert_eq!(l.begin(None), Err(Refusal::Budget));
    assert_eq!(left(l.spent.tokens, l.room.tokens), Some(0));
}

#[test]
fn a_worker_has_its_own_limits_and_pays_into_the_room() {
    let mut l = Ledger {
        each_worker: Limits {
            calls: 1,
            tokens: 0,
            steps: 2,
        },
        ..Ledger::default()
    };
    l.start(1).unwrap();
    l.start(2).unwrap();
    l.begin(Some(1)).unwrap();
    l.end(Some(1), 7, 3);
    assert_eq!(l.begin(Some(1)), Err(Refusal::Budget));
    l.begin(Some(2)).unwrap();
    l.begin(None).unwrap();
    assert_eq!(l.spent.calls, 3);
    assert_eq!(l.workers[&1].spent.tokens, 7);
    assert_eq!(l.spent.tokens, 7);
    l.step(1).unwrap();
    l.step(1).unwrap();
    assert_eq!(l.step(1), Err(Refusal::Limit));
    l.room.steps = 3;
    l.step(2).unwrap();
    assert_eq!(l.step(2), Err(Refusal::Limit), "the steps of the room");
}

#[test]
fn a_worker_over_the_number_waits_for_a_place_and_a_stopped_one_does_nothing() {
    let mut l = Ledger::default();
    for id in 1..=3 {
        l.start(id).unwrap();
    }
    assert_eq!(l.start(4), Err(Refusal::Limit), "three by default");
    l.begin(Some(1)).unwrap();
    l.stop(1);
    l.end(Some(1), 9, 1);
    assert_eq!(l.workers[&1].spent.tokens, 9, "it pays for what was sent");
    assert_eq!(l.begin(Some(1)), Err(Refusal::Stopped));
    assert_eq!(l.step(1), Err(Refusal::Stopped));
    assert_eq!(l.spent.calls, 1);
    l.start(4).unwrap();
    l.workers_at_once = 100;
    for id in 5..=9 {
        l.start(id).unwrap();
    }
    assert_eq!(l.start(10), Err(Refusal::Limit), "never more than eight");
}

#[test]
fn a_text_is_estimated_by_its_length() {
    assert_eq!(estimate(""), 0);
    assert_eq!(estimate("abcd"), 1);
    assert_eq!(estimate("abcde"), 2);
    assert_eq!(estimate("задача"), 3);
}
