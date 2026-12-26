//! SPEC-022 FR-3, FR-12: the ledger of a room as it is kept on disk, shown to the owner and
//! limited by the owner. The rules are in `mcp_terminal_core::spend`.
use mcp_terminal_core::spend::{
    Ledger, Limits, Spent, WORKERS_DEFAULT, WORKERS_MOST, Worker, left,
};
use serde_json::{Value, json};

/// The largest limit; more is no limit in practice and a typing error most likely.
const MOST: u64 = 1_000_000_000;

fn spent_json(s: &Spent) -> Value {
    json!({ "calls": s.calls, "tokens": s.tokens, "steps": s.steps, "ms": s.ms })
}
fn limits_json(l: &Limits) -> Value {
    json!({ "calls": l.calls, "tokens": l.tokens, "steps": l.steps })
}
fn read_spent(v: &Value) -> Option<Spent> {
    Some(Spent {
        calls: v["calls"].as_u64()?,
        tokens: v["tokens"].as_u64()?,
        steps: v["steps"].as_u64()?,
        ms: v["ms"].as_u64()?,
    })
}
fn read_limits(v: &Value) -> Option<Limits> {
    Some(Limits {
        calls: v["calls"].as_u64()?,
        tokens: v["tokens"].as_u64()?,
        steps: v["steps"].as_u64()?,
    })
}

/// `Null` for a room that never had a subagent or a limit.
pub fn kept(l: &Ledger) -> Value {
    if *l == Ledger::default() {
        return Value::Null;
    }
    json!({
        "room": limits_json(&l.room),
        "each_worker": limits_json(&l.each_worker),
        "workers_at_once": l.workers_at_once,
        "spent": spent_json(&l.spent),
        "workers": l.workers.iter().map(|(id, w)| json!({ "id": id, "spent": spent_json(&w.spent) })).collect::<Vec<_>>(),
    })
}

/// A worker that ran when the server stopped does not run any more (FR-12). `None` for what this
/// server would never have written: limits of the owner are not dropped in silence.
pub fn unkept(v: &Value) -> Option<Ledger> {
    if v.is_null() {
        return Some(Ledger::default());
    }
    let workers = v["workers"].as_array()?.iter().map(|w| {
        let spent = read_spent(&w["spent"])?;
        let running = false;
        Some((w["id"].as_u64()?, Worker { spent, running }))
    });
    Some(Ledger {
        room: read_limits(&v["room"])?,
        each_worker: read_limits(&v["each_worker"])?,
        workers_at_once: v["workers_at_once"].as_u64()?,
        spent: read_spent(&v["spent"])?,
        workers: workers.collect::<Option<_>>()?,
    })
}

/// For the card of the room: what was spent, the limits and what is left (`null` without a limit).
pub fn shown(l: &Ledger) -> Value {
    let mut all = spent_json(&l.spent);
    all["limits"] = limits_json(&l.room);
    all["left"] = json!({
        "calls": left(l.spent.calls, l.room.calls),
        "tokens": left(l.spent.tokens, l.room.tokens),
        "steps": left(l.spent.steps, l.room.steps),
    });
    all["each_worker"] = limits_json(&l.each_worker);
    all["workers_at_once"] = json!(l.workers_at_once);
    all["workers"] = l
        .workers
        .iter()
        .map(|(id, w)| {
            let mut one = spent_json(&w.spent);
            one["id"] = json!(id);
            one["running"] = json!(w.running);
            one
        })
        .collect();
    all
}

/// `room:limits` replaces all the limits: a missing one is no limit, a missing number of workers is
/// the default. Nothing changes when one of them is wrong.
pub fn limit(l: &mut Ledger, frame: &Value) -> bool {
    let read = |key: &str, none: u64, most: u64| match &frame[key] {
        Value::Null => Some(none),
        v => v.as_u64().filter(|n| *n <= most),
    };
    let three = |calls, tokens, steps| {
        Some(Limits {
            calls: read(calls, 0, MOST)?,
            tokens: read(tokens, 0, MOST)?,
            steps: read(steps, 0, MOST)?,
        })
    };
    let (Some(room), Some(each_worker), Some(at_once)) = (
        three("calls", "tokens", "steps"),
        three("worker_calls", "worker_tokens", "worker_steps"),
        read("workers", WORKERS_DEFAULT, WORKERS_MOST).filter(|n| *n > 0),
    ) else {
        return false;
    };
    l.room = room;
    l.each_worker = each_worker;
    l.workers_at_once = at_once;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ledger_survives_the_disk_but_its_workers_stop() {
        assert_eq!(kept(&Ledger::default()), Value::Null);
        assert_eq!(unkept(&Value::Null), Some(Ledger::default()));
        let mut l = Ledger::default();
        assert!(limit(
            &mut l,
            &json!({ "calls": 5, "worker_steps": 9, "workers": 2 })
        ));
        l.start(4).unwrap();
        l.begin(Some(4)).unwrap();
        l.end(Some(4), 30, 20);
        let back = unkept(&kept(&l)).expect("it reads what it wrote");
        l.stop(4);
        assert_eq!(back, l);
        assert_eq!(unkept(&json!({ "room": {} })), None);
    }

    #[test]
    fn a_wrong_limit_changes_nothing() {
        let mut l = Ledger::default();
        assert!(limit(&mut l, &json!({ "calls": 5 })));
        let before = l.clone();
        for wrong in [
            json!({ "calls": -1 }),
            json!({ "calls": 1, "tokens": 1.5 }),
            json!({ "steps": "9" }),
            json!({ "worker_tokens": MOST + 1 }),
            json!({ "workers": 0 }),
            json!({ "workers": 9 }),
        ] {
            assert!(!limit(&mut l, &wrong), "{wrong}");
            assert_eq!(l, before);
        }
        assert_eq!(
            shown(&l)["left"],
            json!({ "calls": 5, "tokens": null, "steps": null })
        );
    }
}
