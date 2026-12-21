//! SPEC-021: one opt-in, bounded, in-memory room. No transport, timers, callbacks or external actions.
//! The trusted host supplies the human owner and authenticated subjects; ids and role labels are
//! NOT credentials. Never expose these methods by accepting a caller identity in MCP arguments.
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Subject(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Denied,
    Closed,
    Invalid,
    Conflict,
    NotReady,
    Limit,
    /// SPEC-021-rooms-2 FR-18: tasks that wait for each other.
    Cycle,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Assigned,
    Received,
    Reported,
    Accepted,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Waiting,
    Delivered,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    ReviewNow,
    ExactOffer,
}
/// The recipient can see this excerpt, never the source report or its other paragraphs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub source: WorkId,
    pub author: Subject,
    pub excerpt: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: WorkId,
    pub brief: String,
    pub phase: Phase,
    pub origin: Option<Origin>,
}
/// The next work id identifies a single logical handoff in this room across retries.
#[derive(Clone, Copy)]
pub struct Plan<'a> {
    pub source: WorkId,
    pub next: WorkId,
    pub recipient: Subject,
    pub brief: &'a str,
    pub excerpt: &'a str,
}

// Local memory guardrails, not product quotas, retention or an identity/invitation protocol.
const MAX_MEMBERS: usize = 32;
const MAX_SLOTS: usize = 128;
const SHORT: usize = 2048;
const REPORT_LIMIT: usize = 8192;
fn text(s: &str, max: usize) -> Result<(), Error> {
    if s.len() > max || s.trim().is_empty() {
        Err(Error::Invalid)
    } else {
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatState {
    Invited,
    Joined,
    Revoked,
}
struct Seat {
    role: String,
    state: SeatState,
}
struct Report {
    body: String,
    offer: Option<String>,
}
struct Work {
    recipient: Subject,
    item: Item,
    report: Option<Report>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantState {
    Pending,
    Delivered,
    Cancelled,
}
struct Grant {
    source: WorkId,
    recipient: Subject,
    brief: String,
    excerpt: String,
    state: GrantState,
}
impl Grant {
    fn matches(&self, p: Plan<'_>) -> bool {
        self.source == p.source
            && self.recipient == p.recipient
            && self.brief == p.brief
            && self.excerpt == p.excerpt
    }
}

/// Owner-only metadata. No submitted text or excerpt is included in the status view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberSummary {
    pub subject: Subject,
    pub role: String,
    pub state: SeatState,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSummary {
    pub id: WorkId,
    pub recipient: Subject,
    pub phase: Phase,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffSummary {
    pub next: WorkId,
    pub source: WorkId,
    pub to: Subject,
    pub state: GrantState,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overview {
    pub closed: bool,
    pub members: Vec<MemberSummary>,
    pub tasks: Vec<TaskSummary>,
    pub handoffs: Vec<HandoffSummary>,
}

/// Everything a room holds, as plain data, for a host that keeps rooms across its restarts
/// (SPEC-021-rooms-2 FR-3). [`Room::restore`] takes back only what the model itself could have made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub owner: Subject,
    pub coordinator: Subject,
    pub goal: String,
    pub closed: bool,
    pub seats: Vec<SeatSnapshot>,
    pub work: Vec<WorkSnapshot>,
    pub grants: Vec<GrantSnapshot>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatSnapshot {
    pub subject: Subject,
    pub role: String,
    pub state: SeatState,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkSnapshot {
    pub recipient: Subject,
    pub item: Item,
    /// The report and the exact part of it the author offered to pass on.
    pub report: Option<(String, Option<String>)>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSnapshot {
    pub next: WorkId,
    pub source: WorkId,
    pub recipient: Subject,
    pub brief: String,
    pub excerpt: String,
    pub state: GrantState,
}

pub struct Room {
    owner: Subject,
    coordinator: Subject,
    goal: String,
    closed: bool,
    seats: BTreeMap<Subject, Seat>,
    work: BTreeMap<WorkId, Work>,
    grants: BTreeMap<WorkId, Grant>,
}
impl Room {
    /// The whole room as plain data, for the host to keep.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            owner: self.owner,
            coordinator: self.coordinator,
            goal: self.goal.clone(),
            closed: self.closed,
            seats: self
                .seats
                .iter()
                .map(|(&subject, s)| SeatSnapshot {
                    subject,
                    role: s.role.clone(),
                    state: s.state,
                })
                .collect(),
            work: self
                .work
                .values()
                .map(|w| WorkSnapshot {
                    recipient: w.recipient,
                    item: w.item.clone(),
                    report: w.report.as_ref().map(|r| (r.body.clone(), r.offer.clone())),
                })
                .collect(),
            grants: self
                .grants
                .iter()
                .map(|(&next, g)| GrantSnapshot {
                    next,
                    source: g.source,
                    recipient: g.recipient,
                    brief: g.brief.clone(),
                    excerpt: g.excerpt.clone(),
                    state: g.state,
                })
                .collect(),
        }
    }
    /// A room as it was kept. Data the model would never have made is refused as `Invalid`: texts
    /// out of their limits, a coordinator without the coordinator's seat, work or grants for
    /// subjects without a seat, a report that does not match its phase, an offer that is not part
    /// of its report, a delivered grant without its work or a waiting one with it, repeated ids.
    pub fn restore(s: Snapshot) -> Result<Self, Error> {
        text(&s.goal, SHORT)?;
        if s.owner == s.coordinator || s.seats.len() > MAX_MEMBERS {
            return Err(Error::Invalid);
        }
        let mut seats = BTreeMap::new();
        for seat in s.seats {
            text(&seat.role, 96)?;
            let kept = Seat {
                role: seat.role,
                state: seat.state,
            };
            if seat.subject == s.owner || seats.insert(seat.subject, kept).is_some() {
                return Err(Error::Invalid);
            }
        }
        if !seats
            .get(&s.coordinator)
            .is_some_and(|c| c.role == "coordinator")
        {
            return Err(Error::Invalid);
        }
        let mut work = BTreeMap::new();
        for w in s.work {
            text(&w.item.brief, SHORT)?;
            if let Some(o) = &w.item.origin {
                text(&o.excerpt, SHORT)?;
            }
            let reported = matches!(w.item.phase, Phase::Reported | Phase::Accepted);
            if !seats.contains_key(&w.recipient) || reported != w.report.is_some() {
                return Err(Error::Invalid);
            }
            let report = match w.report {
                None => None,
                Some((body, offer)) => {
                    text(&body, REPORT_LIMIT)?;
                    if let Some(o) = &offer {
                        text(o, SHORT)?;
                        if !body.contains(o.as_str()) {
                            return Err(Error::Invalid);
                        }
                    }
                    Some(Report { body, offer })
                }
            };
            let id = w.item.id;
            let kept = Work {
                recipient: w.recipient,
                item: w.item,
                report,
            };
            if work.insert(id, kept).is_some() {
                return Err(Error::Invalid);
            }
        }
        let mut grants = BTreeMap::new();
        for g in s.grants {
            text(&g.brief, SHORT)?;
            text(&g.excerpt, SHORT)?;
            let delivered = g.state == GrantState::Delivered;
            if g.source == g.next
                || !seats.contains_key(&g.recipient)
                || delivered != work.contains_key(&g.next)
            {
                return Err(Error::Invalid);
            }
            let kept = Grant {
                source: g.source,
                recipient: g.recipient,
                brief: g.brief,
                excerpt: g.excerpt,
                state: g.state,
            };
            if grants.insert(g.next, kept).is_some() {
                return Err(Error::Invalid);
            }
        }
        let reserved = grants
            .values()
            .filter(|g: &&Grant| g.state != GrantState::Delivered)
            .count();
        if work.len() + reserved > MAX_SLOTS {
            return Err(Error::Invalid);
        }
        Ok(Self {
            owner: s.owner,
            coordinator: s.coordinator,
            goal: s.goal,
            closed: s.closed,
            seats,
            work,
            grants,
        })
    }
    /// Trusted owner opts in and nominates a coordinator; even that agent must explicitly join.
    pub fn open(owner: Subject, coordinator: Subject, goal: &str) -> Result<Self, Error> {
        text(goal, SHORT)?;
        if owner == coordinator {
            return Err(Error::Invalid);
        }
        let seats = BTreeMap::from([(
            coordinator,
            Seat {
                role: "coordinator".into(),
                state: SeatState::Invited,
            },
        )]);
        Ok(Self {
            owner,
            coordinator,
            goal: goal.into(),
            closed: false,
            seats,
            work: BTreeMap::new(),
            grants: BTreeMap::new(),
        })
    }
    pub fn overview(&self, actor: Subject) -> Result<Overview, Error> {
        self.owner(actor)?;
        Ok(Overview {
            closed: self.closed,
            members: self
                .seats
                .iter()
                .map(|(&subject, s)| MemberSummary {
                    subject,
                    role: s.role.clone(),
                    state: s.state,
                })
                .collect(),
            tasks: self
                .work
                .iter()
                .map(|(&id, w)| TaskSummary {
                    id,
                    recipient: w.recipient,
                    phase: w.item.phase,
                })
                .collect(),
            handoffs: self
                .grants
                .iter()
                .map(|(&next, g)| HandoffSummary {
                    next,
                    source: g.source,
                    to: g.recipient,
                    state: g.state,
                })
                .collect(),
        })
    }
    /// SPEC-021-rooms-2 FR-15: the coordinator's view of every task, who holds it and in which
    /// phase, never its text, report or offer. Nobody else sees it.
    pub fn progress(&self, actor: Subject) -> Result<Vec<TaskSummary>, Error> {
        self.member(actor)?;
        if actor != self.coordinator {
            return Err(Error::Denied);
        }
        Ok(self
            .work
            .iter()
            .map(|(&id, w)| TaskSummary {
                id,
                recipient: w.recipient,
                phase: w.item.phase,
            })
            .collect())
    }
    fn owner(&self, actor: Subject) -> Result<(), Error> {
        if actor == self.owner {
            Ok(())
        } else {
            Err(Error::Denied)
        }
    }
    fn live(&self) -> Result<(), Error> {
        if self.closed {
            Err(Error::Closed)
        } else {
            Ok(())
        }
    }
    fn joined(&self, actor: Subject) -> bool {
        self.seats
            .get(&actor)
            .is_some_and(|s| s.state == SeatState::Joined)
    }
    fn member(&self, actor: Subject) -> Result<(), Error> {
        if !self.joined(actor) {
            return Err(Error::Denied);
        }
        self.live()
    }
    fn free_slot(&self) -> Result<(), Error> {
        // Pending and cancelled ids are reserved. A delivered grant already occupies one work slot.
        let reserved = self
            .grants
            .values()
            .filter(|g| g.state != GrantState::Delivered)
            .count();
        if self.work.len() + reserved >= MAX_SLOTS {
            Err(Error::Limit)
        } else {
            Ok(())
        }
    }
    pub fn invite(&mut self, actor: Subject, subject: Subject, role: &str) -> Result<(), Error> {
        self.owner(actor)?;
        self.live()?;
        if subject == self.owner {
            return Err(Error::Invalid);
        }
        text(role, 96)?;
        if let Some(s) = self.seats.get(&subject) {
            return match s.state {
                SeatState::Revoked => Err(Error::Denied),
                _ if s.role == role => Ok(()),
                _ => Err(Error::Conflict),
            };
        }
        if self.seats.len() >= MAX_MEMBERS {
            return Err(Error::Limit);
        }
        self.seats.insert(
            subject,
            Seat {
                role: role.into(),
                state: SeatState::Invited,
            },
        );
        Ok(())
    }
    pub fn join(&mut self, actor: Subject) -> Result<(), Error> {
        match self.seats.get(&actor).map(|s| s.state) {
            Some(SeatState::Invited | SeatState::Joined) => {}
            _ => return Err(Error::Denied),
        }
        self.live()?;
        self.seats.get_mut(&actor).ok_or(Error::Denied)?.state = SeatState::Joined;
        Ok(())
    }
    pub fn seat_state(&self, subject: Subject) -> Option<SeatState> {
        self.seats.get(&subject).map(|s| s.state)
    }
    pub fn seat_role(&self, subject: Subject) -> Option<&str> {
        self.seats.get(&subject).map(|s| s.role.as_str())
    }
    pub fn seat_count(&self) -> usize {
        self.seats.len()
    }
    /// SPEC-021-rooms-2 FR-7: a joined member's own submitted reports `(id, body, offer)`, for
    /// restoring its role card after context loss; never reveals another member's report.
    pub fn own_reports(
        &self,
        actor: Subject,
    ) -> Result<Vec<(WorkId, String, Option<String>)>, Error> {
        self.member(actor)?;
        Ok(self
            .work
            .values()
            .filter(|w| w.recipient == actor)
            .filter_map(|w| {
                w.report
                    .as_ref()
                    .map(|r| (w.item.id, r.body.clone(), r.offer.clone()))
            })
            .collect())
    }
    /// SPEC-021-rooms-2 FR-13: claims an unredeemed coordinator seat on the first valid `room_join`.
    pub fn bind_coordinator(&mut self, actor: Subject, coordinator: Subject) -> Result<(), Error> {
        self.owner(actor)?;
        self.live()?;
        if coordinator == self.owner {
            return Err(Error::Invalid);
        }
        match self.seats.get(&coordinator).map(|s| s.state) {
            Some(SeatState::Revoked) => return Err(Error::Denied),
            Some(_) => return Err(Error::Conflict),
            None => {}
        }
        if self.seats.get(&self.coordinator).map(|s| s.state) != Some(SeatState::Invited) {
            return Err(Error::Conflict);
        }
        let placeholder = self.coordinator;
        self.seats.remove(&placeholder);
        self.coordinator = coordinator;
        self.seats.insert(
            coordinator,
            Seat {
                role: "coordinator".into(),
                state: SeatState::Joined,
            },
        );
        Ok(())
    }
    /// SPEC-021-rooms-2 FR-1: claims an unredeemed role invitation on the first valid `room_join`.
    pub fn bind_role(&mut self, actor: Subject, subject: Subject, role: &str) -> Result<(), Error> {
        self.owner(actor)?;
        self.live()?;
        if subject == self.owner || role == "coordinator" {
            return Err(Error::Invalid);
        }
        text(role, 96)?;
        match self.seats.get(&subject).map(|s| s.state) {
            Some(SeatState::Revoked) => return Err(Error::Denied),
            Some(_) => return Err(Error::Conflict),
            None => {}
        }
        if self.seats.len() >= MAX_MEMBERS {
            return Err(Error::Limit);
        }
        self.seats.insert(
            subject,
            Seat {
                role: role.into(),
                state: SeatState::Joined,
            },
        );
        Ok(())
    }
    pub fn goal(&self, actor: Subject) -> Result<&str, Error> {
        self.member(actor)?;
        Ok(&self.goal)
    }
    pub fn assign(
        &mut self,
        actor: Subject,
        id: WorkId,
        target: Subject,
        brief: &str,
    ) -> Result<(), Error> {
        self.member(actor)?;
        if actor != self.coordinator
            || !self
                .seats
                .get(&target)
                .is_some_and(|s| s.state != SeatState::Revoked)
        {
            return Err(Error::Denied);
        }
        text(brief, SHORT)?;
        if self.grants.contains_key(&id) {
            return Err(Error::Conflict);
        }
        if let Some(w) = self.work.get(&id) {
            return if w.recipient == target && w.item.brief == brief {
                Ok(())
            } else {
                Err(Error::Conflict)
            };
        }
        self.free_slot()?;
        self.work.insert(
            id,
            Work {
                recipient: target,
                item: Item {
                    id,
                    brief: brief.into(),
                    phase: Phase::Assigned,
                    origin: None,
                },
                report: None,
            },
        );
        Ok(())
    }
    pub fn inbox(&self, actor: Subject) -> Result<Vec<Item>, Error> {
        self.member(actor)?;
        Ok(self
            .work
            .values()
            .filter(|w| w.recipient == actor)
            .map(|w| w.item.clone())
            .collect())
    }
    fn own_work(&mut self, actor: Subject, id: WorkId) -> Result<&mut Work, Error> {
        self.member(actor)?;
        self.work
            .get_mut(&id)
            .filter(|w| w.recipient == actor)
            .ok_or(Error::Denied)
    }
    pub fn ack(&mut self, actor: Subject, id: WorkId) -> Result<(), Error> {
        let w = self.own_work(actor, id)?;
        if w.item.phase == Phase::Assigned {
            w.item.phase = Phase::Received;
        }
        Ok(())
    }
    /// `body` is the report to the supervisor, not a transcript. No author-private notes field.
    /// A voluntary offer alone cannot deliver anything; it must match a specific owner grant.
    pub fn submit(
        &mut self,
        actor: Subject,
        id: WorkId,
        body: &str,
        offer: Option<&str>,
    ) -> Result<(), Error> {
        let w = self.own_work(actor, id)?;
        text(body, REPORT_LIMIT)?;
        if let Some(s) = offer {
            text(s, SHORT)?;
            if !body.contains(s) {
                return Err(Error::Invalid);
            }
        }
        if let Some(old) = &w.report {
            return if old.body == body && old.offer.as_deref() == offer {
                Ok(())
            } else {
                Err(Error::Conflict)
            };
        }
        w.report = Some(Report {
            body: body.into(),
            offer: offer.map(str::to_owned),
        });
        w.item.phase = Phase::Reported;
        let pending: Vec<_> = self
            .grants
            .iter()
            .filter(|(_, g)| g.source == id && g.state == GrantState::Pending)
            .map(|(k, _)| *k)
            .collect();
        for target_id in pending {
            self.try_deliver(target_id, false);
        }
        Ok(())
    }
    /// Only the owner and original assignee can review the whole report. Coordination is not reading authority.
    pub fn report(&self, actor: Subject, id: WorkId) -> Result<Option<&str>, Error> {
        if actor != self.owner {
            self.member(actor)?;
        }
        let supervisor = actor == self.owner;
        let w = self.work.get(&id).ok_or(if supervisor {
            Error::NotReady
        } else {
            Error::Denied
        })?;
        if !supervisor && w.recipient != actor {
            return Err(Error::Denied);
        }
        Ok(w.report.as_ref().map(|r| r.body.as_str()))
    }
    pub fn handoff(
        &mut self,
        actor: Subject,
        p: Plan<'_>,
        mode: Approval,
    ) -> Result<Transfer, Error> {
        self.owner(actor)?;
        self.live()?;
        text(p.brief, SHORT)?;
        text(p.excerpt, SHORT)?;
        if p.source == p.next {
            return Err(Error::Invalid);
        }
        let src = self.work.get(&p.source).ok_or(Error::NotReady)?;
        if !self.joined(src.recipient) || !self.joined(p.recipient) {
            return Err(Error::Denied);
        }
        if let Some(g) = self.grants.get(&p.next) {
            if !g.matches(p) || g.state == GrantState::Cancelled {
                return Err(Error::Conflict);
            }
            if g.state == GrantState::Delivered {
                return Ok(Transfer::Delivered);
            }
        } else if self.work.contains_key(&p.next) {
            return Err(Error::Conflict);
        }
        if mode == Approval::ReviewNow {
            let r = src.report.as_ref().ok_or(Error::NotReady)?;
            if !r.body.contains(p.excerpt) {
                return Err(Error::Invalid);
            }
        }
        if !self.grants.contains_key(&p.next) {
            self.free_slot()?;
            self.grants.insert(
                p.next,
                Grant {
                    source: p.source,
                    recipient: p.recipient,
                    brief: p.brief.into(),
                    excerpt: p.excerpt.into(),
                    state: GrantState::Pending,
                },
            );
        }
        Ok(if self.try_deliver(p.next, mode == Approval::ReviewNow) {
            Transfer::Delivered
        } else {
            Transfer::Waiting
        })
    }
    fn try_deliver(&mut self, next: WorkId, reviewed: bool) -> bool {
        let Some(g) = self.grants.get(&next) else {
            return false;
        };
        let Some(src) = self.work.get(&g.source) else {
            return false;
        };
        let Some(rep) = src.report.as_ref() else {
            return false;
        };
        if self.closed
            || g.state != GrantState::Pending
            || !self.joined(src.recipient)
            || !self.joined(g.recipient)
            || (!reviewed && rep.offer.as_deref() != Some(&g.excerpt))
        {
            return false;
        }
        let origin = Origin {
            source: g.source,
            author: src.recipient,
            excerpt: g.excerpt.clone(),
        };
        let record = Work {
            recipient: g.recipient,
            item: Item {
                id: next,
                brief: g.brief.clone(),
                phase: Phase::Assigned,
                origin: Some(origin),
            },
            report: None,
        };
        if let std::collections::btree_map::Entry::Vacant(slot) = self.work.entry(next) {
            slot.insert(record);
            self.grants
                .get_mut(&next)
                .expect("existing reserved delivery")
                .state = GrantState::Delivered;
            return true;
        }
        false
    }
    pub fn cancel(&mut self, actor: Subject, next: WorkId) -> Result<(), Error> {
        self.owner(actor)?;
        self.live()?;
        let g = self.grants.get_mut(&next).ok_or(Error::NotReady)?;
        if g.state == GrantState::Delivered {
            return Err(Error::Conflict);
        }
        g.state = GrantState::Cancelled;
        Ok(())
    }
    pub fn revoke(&mut self, actor: Subject, subject: Subject) -> Result<(), Error> {
        self.owner(actor)?;
        self.live()?;
        self.seats.get_mut(&subject).ok_or(Error::NotReady)?.state = SeatState::Revoked;
        for g in self.grants.values_mut() {
            if g.state == GrantState::Pending
                && (g.recipient == subject
                    || self
                        .work
                        .get(&g.source)
                        .is_some_and(|w| w.recipient == subject))
            {
                g.state = GrantState::Cancelled;
            }
        }
        Ok(())
    }
    /// Close freezes new work. Already delivered data cannot be withdrawn from a client.
    pub fn close(&mut self, actor: Subject) -> Result<(), Error> {
        self.owner(actor)?;
        self.closed = true;
        for g in self
            .grants
            .values_mut()
            .filter(|g| g.state == GrantState::Pending)
        {
            g.state = GrantState::Cancelled;
        }
        Ok(())
    }
    pub fn accept(&mut self, actor: Subject, id: WorkId) -> Result<(), Error> {
        self.owner(actor)?;
        self.live()?;
        let w = self.work.get_mut(&id).ok_or(Error::NotReady)?;
        if w.report.is_none() {
            return Err(Error::NotReady);
        }
        w.item.phase = Phase::Accepted;
        Ok(())
    }
}
