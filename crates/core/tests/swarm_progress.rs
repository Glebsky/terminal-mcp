//! SPEC-021-rooms-2 task 5, FR-15 and AC15: what the coordinator may see of every task of the
//! room: who holds it and in which phase, never its text, report or offer; nobody else sees it.
use mcp_terminal_core::swarm::{Error, Phase, Room, Subject, WorkId};

const OWNER: Subject = Subject(100);
const COORD: Subject = Subject(1);
const A: Subject = Subject(2);
const B: Subject = Subject(3);
const OUTSIDER: Subject = Subject(9);
const ONE: WorkId = WorkId(1);
const TWO: WorkId = WorkId(2);
const THREE: WorkId = WorkId(3);

fn team() -> Room {
    let mut r = Room::open(OWNER, COORD, "Проверить обзор заданий").expect("owner opens a room");
    r.join(COORD).unwrap();
    r.invite(OWNER, A, "dev").unwrap();
    r.invite(OWNER, B, "qa").unwrap();
    r.join(A).unwrap();
    r.join(B).unwrap();
    r.assign(COORD, ONE, A, "Первое задание").unwrap();
    r.assign(COORD, TWO, B, "Второе задание").unwrap();
    r.assign(COORD, THREE, A, "Третье задание").unwrap();
    r.ack(A, ONE).unwrap();
    r.submit(A, ONE, "Отчёт по первому", None).unwrap();
    r.ack(B, TWO).unwrap();
    r
}

#[test]
fn the_coordinator_sees_holder_and_phase_of_every_task() {
    let r = team();
    let rows = r
        .progress(COORD)
        .expect("the coordinator sees the progress");
    let find = |id: WorkId| {
        rows.iter()
            .find(|t| t.id == id)
            .map(|t| (t.recipient, t.phase))
    };
    assert_eq!(rows.len(), 3, "every task of the room is listed: {rows:?}");
    assert_eq!(find(ONE), Some((A, Phase::Reported)));
    assert_eq!(find(TWO), Some((B, Phase::Received)));
    assert_eq!(find(THREE), Some((A, Phase::Assigned)));
}

#[test]
fn an_accepted_task_shows_as_accepted() {
    let mut r = team();
    r.accept(OWNER, ONE).unwrap();
    let rows = r.progress(COORD).unwrap();
    let phase = rows.iter().find(|t| t.id == ONE).map(|t| t.phase);
    assert_eq!(phase, Some(Phase::Accepted));
}

#[test]
fn nobody_but_the_coordinator_sees_the_progress() {
    let r = team();
    for who in [A, B, OUTSIDER, OWNER] {
        assert_eq!(
            r.progress(who),
            Err(Error::Denied),
            "{who:?} must be refused"
        );
    }
}

#[test]
fn a_closed_room_shows_no_progress() {
    let mut r = team();
    r.close(OWNER).unwrap();
    assert_eq!(r.progress(COORD), Err(Error::Closed));
}
