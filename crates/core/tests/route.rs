//! SPEC-022 task 3 (FR-13, FR-14, FR-15; AC12, AC13): the choice of a model on a clock of the test.
use mcp_terminal_core::route::{
    End, Kind, Model, PAUSE_MS, Refusal, Router, Service, Target, Want,
};

const T: u64 = 1_800_000_000_000;

fn model(name: &str, kinds: &[Kind], tools: Option<bool>) -> Model {
    Model {
        name: name.into(),
        kinds: kinds.to_vec(),
        tools,
    }
}
fn service(id: &str, models: Vec<Model>) -> Service {
    Service {
        id: id.into(),
        models,
        per_minute: 0,
        per_hour: 0,
    }
}
fn at(service: &str, model: &str) -> Target {
    Target {
        service: service.into(),
        model: model.into(),
    }
}
fn kind(kind: Kind) -> Want {
    Want {
        kind: Some(kind),
        ..Want::default()
    }
}
fn named(model: &str) -> Want {
    Want {
        model: Some(model.into()),
        ..Want::default()
    }
}
fn two() -> Vec<Service> {
    vec![
        service("one", vec![model("a", &[], None)]),
        service("two", vec![model("b", &[], None)]),
    ]
}

#[test]
fn a_task_gets_a_model_marked_for_it_then_an_unmarked_one_then_any() {
    let list = [service(
        "s",
        vec![
            model("write", &[Kind::Writing], None),
            model("plain", &[], None),
            model("think", &[Kind::Review], None),
        ],
    )];
    let mut r = Router::default();
    let mut tried = Vec::new();
    for expected in ["think", "plain", "write"] {
        let got = r.begin(&list, 0, &kind(Kind::Review), &tried, T).unwrap();
        assert_eq!(got, at("s", expected));
        tried.push(got);
    }
    assert_eq!(
        r.begin(&list, 0, &kind(Kind::Review), &tried, T),
        Err(Refusal::NoService)
    );
}

#[test]
fn a_named_model_or_service_is_never_replaced() {
    let list = two();
    let mut r = Router::default();
    let b = r.begin(&list, 0, &named("b"), &[], T).unwrap();
    assert_eq!(b, at("two", "b"));
    r.end(&b, End::ModelBusy, T);
    assert_eq!(
        r.begin(&list, 0, &named("b"), &[], T),
        Err(Refusal::Until(T + PAUSE_MS))
    );
    let only = Want {
        service: Some("two".into()),
        ..Want::default()
    };
    assert_eq!(
        r.begin(&list, 0, &only, &[], T),
        Err(Refusal::Until(T + PAUSE_MS))
    );
    assert_eq!(
        r.begin(&list, 0, &named("c"), &[], T),
        Err(Refusal::NoService)
    );
}

#[test]
fn a_model_without_tools_is_never_a_worker() {
    let list = [service(
        "s",
        vec![model("talk", &[], Some(false)), model("work", &[], None)],
    )];
    let mut r = Router::default();
    let worker = Want {
        tools: true,
        ..Want::default()
    };
    assert_eq!(r.begin(&list, 0, &worker, &[], T), Ok(at("s", "work")));
    let talk = Want {
        tools: true,
        ..named("talk")
    };
    assert_eq!(r.begin(&list, 0, &talk, &[], T), Err(Refusal::NoService));
    assert_eq!(
        r.begin(&list, 0, &named("talk"), &[], T),
        Ok(at("s", "talk"))
    );
}

#[test]
fn a_busy_model_rests_45_seconds_and_its_neighbour_does_not() {
    let list = [service(
        "s",
        vec![model("a", &[], None), model("b", &[], None)],
    )];
    let mut r = Router::default();
    let any = Want::default();
    let a = r.begin(&list, 0, &any, &[], T).unwrap();
    assert_eq!(a, at("s", "a"));
    r.end(&a, End::ModelBusy, T);
    assert_eq!(
        r.begin(&list, 0, &any, &[], T + PAUSE_MS - 1),
        Ok(at("s", "b"))
    );
    assert_eq!(r.begin(&list, 0, &any, &[], T + PAUSE_MS), Ok(a));
}

#[test]
fn a_spent_service_rests_whole_until_the_owner_changes_it() {
    let mut list = two();
    list[0].models.push(model("a2", &[], None));
    let mut r = Router::default();
    let a = r.begin(&list, 0, &Want::default(), &[], T).unwrap();
    r.end(&a, End::ServiceSpent, T);
    assert_eq!(r.paused("one", T), Some(T + PAUSE_MS));
    assert_eq!(r.paused("one", T + PAUSE_MS), None);
    assert_eq!(
        r.begin(&list, 0, &Want::default(), &[], T),
        Ok(at("two", "b"))
    );
    assert_eq!(
        r.begin(&list, 0, &named("a2"), &[], T),
        Err(Refusal::Until(T + PAUSE_MS))
    );
    r.renew("one");
    assert_eq!(r.begin(&list, 0, &Want::default(), &[], T), Ok(a));
}

#[test]
fn a_failure_pauses_nothing_and_is_not_asked_twice_in_one_consultation() {
    let list = two();
    let mut r = Router::default();
    let a = r.begin(&list, 0, &Want::default(), &[], T).unwrap();
    r.end(&a, End::Failed, T);
    let tried = [a.clone()];
    assert_eq!(
        r.begin(&list, 0, &Want::default(), &tried, T),
        Ok(at("two", "b"))
    );
    assert_eq!(r.begin(&list, 0, &Want::default(), &[], T), Ok(a));
}

#[test]
fn requests_a_minute_move_to_another_service_or_wait_for_the_first_to_leave() {
    let mut list = two();
    list[0].per_minute = 2;
    let mut r = Router::default();
    let any = Want::default();
    assert_eq!(r.begin(&list, 0, &any, &[], T), Ok(at("one", "a")));
    assert_eq!(r.begin(&list, 0, &any, &[], T + 1_000), Ok(at("one", "a")));
    assert_eq!(r.begin(&list, 0, &any, &[], T + 2_000), Ok(at("two", "b")));
    let a = named("a");
    assert_eq!(
        r.begin(&list, 0, &a, &[], T + 2_000),
        Err(Refusal::Until(T + 60_000))
    );
    assert_eq!(r.begin(&list, 0, &a, &[], T + 60_000), Ok(at("one", "a")));
    assert_eq!(
        r.begin(&list, 0, &a, &[], T + 60_000),
        Err(Refusal::Until(T + 61_000))
    );
}

#[test]
fn requests_an_hour_count_failed_ones_and_outlive_a_change_by_the_owner() {
    let mut list = vec![two().remove(0)];
    list[0].per_hour = 1;
    let mut r = Router::default();
    let any = Want::default();
    let a = r.begin(&list, 0, &any, &[], T).unwrap();
    r.end(&a, End::Failed, T);
    r.renew("one");
    assert_eq!(
        r.begin(&list, 0, &any, &[], T + 3_599_999),
        Err(Refusal::Until(T + 3_600_000))
    );
    assert!(r.begin(&list, 0, &any, &[], T + 3_600_000).is_ok());
}

#[test]
fn the_earliest_of_several_waits_is_told() {
    let mut list = two();
    list[0].per_hour = 1;
    let mut r = Router::default();
    let any = Want::default();
    r.begin(&list, 0, &any, &[], T).unwrap();
    let b = r.begin(&list, 0, &any, &[], T).unwrap();
    r.end(&b, End::ModelBusy, T);
    assert_eq!(
        r.begin(&list, 0, &any, &[], T),
        Err(Refusal::Until(T + PAUSE_MS))
    );
}

#[test]
fn answers_an_hour_are_common_to_all_and_errors_are_no_answers() {
    let list = two();
    let mut r = Router::default();
    let any = Want::default();
    let a = r.begin(&list, 1, &any, &[], T).unwrap();
    // A request on its way may become the last answer of the hour.
    assert!(matches!(
        r.begin(&list, 1, &named("b"), &[], T),
        Err(Refusal::Until(_))
    ));
    r.end(&a, End::Failed, T);
    let b = r.begin(&list, 1, &named("b"), &[], T).unwrap();
    r.end(&b, End::Answered, T + 5);
    let free = T + 5 + 3_600_000;
    assert_eq!(
        r.begin(&list, 1, &any, &[], T + 10),
        Err(Refusal::Until(free))
    );
    assert!(r.begin(&list, 0, &any, &[], T + 10).is_ok());
    assert!(r.begin(&list, 2, &any, &[], free).is_ok());
}

#[test]
fn one_consultation_at_a_time() {
    let mut r = Router::default();
    assert!(r.consult());
    assert!(!r.consult());
    r.consulted();
    assert!(r.consult());
}

#[test]
fn a_consultation_makes_three_attempts_and_no_more() {
    let names = ["a", "b", "c", "d"];
    let list = [service(
        "s",
        names.iter().map(|n| model(n, &[], None)).collect(),
    )];
    let mut r = Router::default();
    let any = Want::default();
    let mut tried = Vec::new();
    for name in &names[..3] {
        let got = r.begin(&list, 0, &any, &tried, T).unwrap();
        assert_eq!(got, at("s", name));
        r.end(&got, End::ModelBusy, T);
        tried.push(got);
    }
    assert_eq!(
        r.begin(&list, 0, &any, &tried, T),
        Err(Refusal::NoService),
        "the fourth is free, but the attempts are spent"
    );
    assert_eq!(r.begin(&list, 0, &any, &[], T), Ok(at("s", "d")));
}

#[test]
fn when_every_tried_model_rests_the_time_is_told() {
    let list = two();
    let mut r = Router::default();
    let any = Want::default();
    let mut tried = Vec::new();
    for _ in 0..2 {
        let got = r.begin(&list, 0, &any, &tried, T).unwrap();
        r.end(&got, End::ModelBusy, T);
        tried.push(got);
    }
    assert_eq!(
        r.begin(&list, 0, &any, &tried, T),
        Err(Refusal::Until(T + PAUSE_MS))
    );
}
