//! Public domain boundary, not a network/auth test. Identities stand for verified host principals.
use mcp_terminal_core::swarm::{
    Approval, Error, Origin, Phase, Plan, Room, Subject, Transfer, WorkId,
};

const OWNER: Subject = Subject(100);
const COORD: Subject = Subject(1);
const A: Subject = Subject(2);
const B: Subject = Subject(3);
const C: Subject = Subject(4);
const FIRST: WorkId = WorkId(11);
const NEXT: WorkId = WorkId(12);
const GOAL: &str = "Проверить инструкцию установки";
const LINE: &str = "В шаге 3 нет ссылки";
const BODY: &str = "В шаге 3 нет ссылки\n\nВторой абзац не предназначен проверяющему.";
const BRIEF: &str = "Проверь шаг 3";

fn team() -> Room {
    let mut r = Room::open(OWNER, COORD, GOAL).expect("owner opens room");
    r.join(COORD).unwrap();
    r.invite(OWNER, A, "QA").unwrap();
    r.invite(OWNER, B, "QA").unwrap(); // labels deliberately identical
    r.join(A).unwrap();
    r.join(B).unwrap();
    r.assign(COORD, FIRST, A, "Проверьте инструкцию").unwrap();
    r
}
fn plan() -> Plan<'static> {
    Plan {
        source: FIRST,
        next: NEXT,
        recipient: B,
        brief: BRIEF,
        excerpt: LINE,
    }
}
fn only_fragment(r: &Room) {
    let rows = r.inbox(B).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, NEXT);
    assert_eq!(rows[0].brief, BRIEF);
    assert_eq!(rows[0].phase, Phase::Assigned);
    assert_eq!(
        rows[0].origin,
        Some(Origin {
            source: FIRST,
            author: A,
            excerpt: LINE.into()
        })
    );
    assert_eq!(r.report(B, FIRST), Err(Error::Denied));
    assert_eq!(r.inbox(C), Err(Error::Denied));
}

#[test]
fn membership_is_explicit_owner_bound_and_not_a_display_name() {
    let mut r = Room::open(OWNER, COORD, GOAL).unwrap();
    assert_eq!(r.inbox(COORD), Err(Error::Denied));
    assert_eq!(r.join(C), Err(Error::Denied));
    r.join(COORD).unwrap();
    assert_eq!(r.invite(COORD, C, "QA"), Err(Error::Denied));
    r.invite(OWNER, A, "coordinator").unwrap();
    r.assign(COORD, FIRST, A, "Анализ текста").unwrap();
    assert_eq!(r.inbox(A), Err(Error::Denied));
    r.join(A).unwrap();
    assert_eq!(r.goal(A), Ok(GOAL));
    assert_eq!(r.assign(A, NEXT, A, "Не моя роль"), Err(Error::Denied));
    assert_eq!(r.goal(C), Err(Error::Denied));
    assert_eq!(r.inbox(A).unwrap().len(), 1);
}
#[test]
fn manual_delivery_is_exact_idempotent_and_distinct_from_acceptance() {
    let mut r = team();
    assert_eq!(
        r.handoff(OWNER, plan(), Approval::ReviewNow),
        Err(Error::NotReady)
    );
    r.ack(A, FIRST).unwrap();
    assert_eq!(r.inbox(A).unwrap()[0].phase, Phase::Received);
    r.submit(A, FIRST, BODY, None).unwrap();
    assert_eq!(r.inbox(A).unwrap()[0].phase, Phase::Reported);
    assert_eq!(r.report(OWNER, FIRST).unwrap(), Some(BODY));
    assert!(r.inbox(B).unwrap().is_empty());
    assert_eq!(
        r.handoff(COORD, plan(), Approval::ReviewNow),
        Err(Error::Denied)
    );
    assert_eq!(
        r.handoff(OWNER, plan(), Approval::ReviewNow),
        Ok(Transfer::Delivered)
    );
    r.submit(A, FIRST, BODY, None).unwrap();
    assert_eq!(
        r.handoff(OWNER, plan(), Approval::ReviewNow),
        Ok(Transfer::Delivered)
    );
    only_fragment(&r);
    assert_eq!(r.accept(B, NEXT), Err(Error::Denied));
    assert_eq!(r.accept(OWNER, NEXT), Err(Error::NotReady));
    r.accept(OWNER, FIRST).unwrap();
    r.ack(A, FIRST).unwrap(); // a late receipt cannot regress acceptance
    r.submit(A, FIRST, BODY, None).unwrap();
    assert_eq!(r.inbox(A).unwrap()[0].phase, Phase::Accepted);
}
#[test]
fn preapproval_needs_the_exact_offer_and_leaves_private_text_out() {
    let mut r = team();
    assert_eq!(
        r.handoff(OWNER, plan(), Approval::ExactOffer),
        Ok(Transfer::Waiting)
    );
    assert!(r.inbox(B).unwrap().is_empty());
    r.submit(A, FIRST, BODY, Some(LINE)).unwrap();
    r.join(B).unwrap(); // reconnect same authenticated subject
    r.submit(A, FIRST, BODY, Some(LINE)).unwrap();
    assert_eq!(
        r.handoff(OWNER, plan(), Approval::ExactOffer),
        Ok(Transfer::Delivered)
    );
    only_fragment(&r);
    assert_eq!(r.inbox(A).unwrap()[0].phase, Phase::Reported);
}
#[test]
fn no_consent_or_changed_offer_never_delivers_silently() {
    let mut r = team();
    r.submit(A, FIRST, BODY, Some("В шаге 3")).unwrap();
    assert!(r.inbox(B).unwrap().is_empty());
    assert_eq!(
        r.handoff(OWNER, plan(), Approval::ExactOffer),
        Ok(Transfer::Waiting)
    );
    assert!(r.inbox(B).unwrap().is_empty());
    let changed = Plan {
        brief: "Совсем другая задача",
        ..plan()
    };
    assert_eq!(
        r.handoff(OWNER, changed, Approval::ReviewNow),
        Err(Error::Conflict)
    );
    assert!(r.inbox(B).unwrap().is_empty());
    assert_eq!(
        r.handoff(OWNER, plan(), Approval::ReviewNow),
        Ok(Transfer::Delivered)
    ); // new owner review
    only_fragment(&r);
}
#[test]
fn foreign_members_cannot_submit_read_or_change_someone_elses_report() {
    let mut r = team();
    assert_eq!(r.submit(B, FIRST, BODY, None), Err(Error::Denied));
    assert_eq!(r.ack(C, FIRST), Err(Error::Denied));
    assert_eq!(r.report(B, FIRST), r.report(B, WorkId(9876))); // no cross-assignment lookup
    assert_eq!(
        r.submit(A, FIRST, BODY, Some("not present")),
        Err(Error::Invalid)
    );
    assert_eq!(r.inbox(A).unwrap()[0].phase, Phase::Assigned);
    r.submit(A, FIRST, BODY, Some(LINE)).unwrap();
    assert_eq!(
        r.submit(A, FIRST, "replacement", None),
        Err(Error::Conflict)
    );
    assert_eq!(r.report(OWNER, FIRST).unwrap(), Some(BODY));
    let wrong = Plan {
        excerpt: "not present",
        ..plan()
    };
    assert_eq!(
        r.handoff(OWNER, wrong, Approval::ReviewNow),
        Err(Error::Invalid)
    );
    assert!(r.inbox(B).unwrap().is_empty());
}
#[test]
fn cancellation_revocation_and_close_stop_pending_delivery() {
    let mut cancelled = team();
    cancelled
        .handoff(OWNER, plan(), Approval::ExactOffer)
        .unwrap();
    cancelled.cancel(OWNER, NEXT).unwrap();
    cancelled.submit(A, FIRST, BODY, Some(LINE)).unwrap();
    assert!(cancelled.inbox(B).unwrap().is_empty());
    assert_eq!(
        cancelled.handoff(OWNER, plan(), Approval::ExactOffer),
        Err(Error::Conflict)
    );
    let mut revoked = team();
    revoked
        .handoff(OWNER, plan(), Approval::ExactOffer)
        .unwrap();
    revoked.revoke(OWNER, B).unwrap();
    revoked.submit(A, FIRST, BODY, Some(LINE)).unwrap();
    assert_eq!(revoked.join(B), Err(Error::Denied));
    assert_eq!(revoked.inbox(B), Err(Error::Denied));
    assert_eq!(revoked.report(OWNER, NEXT), Err(Error::NotReady)); // no new work was created
    let mut closed = team();
    closed.handoff(OWNER, plan(), Approval::ExactOffer).unwrap();
    assert_eq!(closed.close(A), Err(Error::Denied));
    closed.close(OWNER).unwrap();
    closed.close(OWNER).unwrap();
    assert_eq!(
        closed.submit(A, FIRST, BODY, Some(LINE)),
        Err(Error::Closed)
    );
    assert_eq!(
        closed.handoff(OWNER, plan(), Approval::ReviewNow),
        Err(Error::Closed)
    );
    assert_eq!(closed.report(OWNER, NEXT), Err(Error::NotReady));
}
#[test]
fn two_rooms_do_not_share_members_or_data_and_retries_do_not_reassign() {
    let r1 = team();
    let mut r2 = Room::open(OWNER, C, "Другая задача").unwrap();
    assert_eq!(r2.inbox(A), Err(Error::Denied));
    r2.join(C).unwrap();
    r2.assign(C, FIRST, C, "Другая инструкция").unwrap();
    r2.assign(C, FIRST, C, "Другая инструкция").unwrap();
    assert_eq!(r2.assign(C, FIRST, C, "changed"), Err(Error::Conflict));
    assert_eq!(r2.inbox(C).unwrap().len(), 1);
    assert_ne!(r1.inbox(A).unwrap()[0].brief, r2.inbox(C).unwrap()[0].brief);
}

#[test]
fn coordinator_also_receives_only_the_chosen_excerpt() {
    let mut r = team();
    r.submit(A, FIRST, BODY, Some(LINE)).unwrap();
    assert_eq!(r.report(COORD, FIRST), Err(Error::Denied));
    let chosen = Plan {
        recipient: COORD,
        ..plan()
    };
    r.handoff(OWNER, chosen, Approval::ReviewNow).unwrap();
    let row = r.inbox(COORD).unwrap().pop().unwrap();
    assert_eq!(row.origin.unwrap().excerpt, LINE);
    assert_eq!(r.report(COORD, FIRST), Err(Error::Denied));
    assert_eq!(r.report(A, FIRST), Ok(Some(BODY)));
    assert_eq!(r.report(OWNER, FIRST), Ok(Some(BODY)));
}

#[test]
fn owner_can_distinguish_pending_delivered_ack_and_accepted_after_close() {
    use mcp_terminal_core::swarm::{GrantState, SeatState};
    let mut r = team();
    r.handoff(OWNER, plan(), Approval::ExactOffer).unwrap();
    let pending = r.overview(OWNER).unwrap();
    assert!(!pending.closed);
    assert!(
        pending
            .members
            .iter()
            .any(|s| s.subject == B && s.role == "QA" && s.state == SeatState::Joined)
    );
    assert_eq!(pending.handoffs[0].state, GrantState::Pending);
    assert_eq!(pending.handoffs[0].to, B);
    assert!(!pending.tasks.iter().any(|x| x.id == NEXT));
    assert_eq!(r.overview(COORD), Err(Error::Denied));
    r.submit(A, FIRST, BODY, Some(LINE)).unwrap();
    let after = r.overview(OWNER).unwrap();
    assert_eq!(after.handoffs[0].state, GrantState::Delivered);
    assert_eq!(after.handoffs[0].source, FIRST);
    assert_eq!(after.handoffs[0].next, NEXT);
    assert!(
        after
            .tasks
            .iter()
            .any(|x| x.id == NEXT && x.recipient == B && x.phase == Phase::Assigned)
    );
    r.ack(B, NEXT).unwrap();
    r.accept(OWNER, FIRST).unwrap();
    r.close(OWNER).unwrap();
    let final_view = r.overview(OWNER).unwrap();
    assert!(final_view.closed);
    assert!(
        final_view
            .tasks
            .iter()
            .any(|x| x.id == NEXT && x.phase == Phase::Received)
    );
    assert!(
        final_view
            .tasks
            .iter()
            .any(|x| x.id == FIRST && x.phase == Phase::Accepted)
    );
    assert_eq!(r.overview(C), Err(Error::Denied));
}
