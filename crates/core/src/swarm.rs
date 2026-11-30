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
