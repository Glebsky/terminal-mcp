//! SPEC-021-rooms-2 FR-3: a room kept as a snapshot comes back as it was and goes on working, and
//! nothing the model could not have made comes back at all.
use mcp_terminal_core::swarm::{
    Approval, Error, GrantState, Plan, Room, Snapshot, Subject, WorkId,
};

/// One way to break a snapshot.
type Break = fn(&mut Snapshot);

const OWNER: Subject = Subject(0);
const A: Subject = Subject(1);
const B: Subject = Subject(2);

/// A room with a joined coordinator and member, a reported task, a delivered and a waiting handoff.
fn busy() -> Room {
    let mut room = Room::open(OWNER, A, "goal").unwrap();
    room.invite(OWNER, B, "QA").unwrap();
    room.join(A).unwrap();
    room.join(B).unwrap();
    room.assign(A, WorkId(1), B, "brief").unwrap();
    room.ack(B, WorkId(1)).unwrap();
    room.submit(B, WorkId(1), "a body with a line", Some("a line"))
        .unwrap();
    let plan = |next: u64, brief: &'static str, excerpt: &'static str| Plan {
        source: WorkId(1),
        next: WorkId(next),
        recipient: A,
        brief,
        excerpt,
    };
    room.handoff(OWNER, plan(2, "next", "a line"), Approval::ExactOffer)
        .unwrap();
    room.handoff(OWNER, plan(3, "other", "a body"), Approval::ExactOffer)
        .unwrap();
    room
}

#[test]
fn a_restored_room_is_the_room_it_was_and_goes_on() {
    let room = busy();
    let kept = room.snapshot();
    assert_eq!(
        kept.grants.iter().map(|g| g.state).collect::<Vec<_>>(),
        [GrantState::Delivered, GrantState::Pending]
    );
    let mut back = Room::restore(kept.clone()).unwrap();
    assert_eq!(back.snapshot(), kept);
    assert_eq!(back.overview(OWNER), room.overview(OWNER));
    assert_eq!(back.inbox(A), room.inbox(A));
    assert_eq!(back.inbox(B), room.inbox(B));
    assert_eq!(
        back.report(OWNER, WorkId(1)),
        Ok(Some("a body with a line"))
    );
    // Rights come back with the room: the member still cannot assign, the coordinator can.
    assert_eq!(
        back.assign(B, WorkId(9), A, "not the coordinator"),
        Err(Error::Denied)
    );
    back.assign(A, WorkId(9), B, "more").unwrap();
    assert_eq!(back.goal(B), Ok("goal"));
}

#[test]
fn a_snapshot_the_model_could_not_have_made_is_refused() {
    let kept = busy().snapshot();
    let cases: [(&str, Break); 10] = [
        ("an empty goal", |s| s.goal = " ".into()),
        ("the owner as coordinator", |s| s.coordinator = s.owner),
        ("no seat for the coordinator", |s| {
            s.seats.retain(|seat| seat.role != "coordinator")
        }),
        ("a seat twice", |s| s.seats.push(s.seats[1].clone())),
        ("a seat for the owner", |s| {
            let mut seat = s.seats[1].clone();
            seat.subject = s.owner;
            s.seats.push(seat)
        }),
        ("work for a stranger", |s| s.work[0].recipient = Subject(77)),
        ("reported without a report", |s| s.work[0].report = None),
        ("an offer that is not in its report", |s| {
            s.work[0].report = Some(("a body".into(), Some("not in it".into())))
        }),
        ("a delivered handoff as waiting", |s| {
            s.grants[0].state = GrantState::Pending
        }),
        ("a handoff onto its own source", |s| {
            s.grants[1].next = s.grants[1].source
        }),
    ];
    for (what, breaks) in cases {
        let mut broken = kept.clone();
        breaks(&mut broken);
        assert_eq!(Room::restore(broken).err(), Some(Error::Invalid), "{what}");
    }
    // The table itself is sound: the unbroken snapshot comes back.
    assert!(Room::restore(kept).is_ok());
}
