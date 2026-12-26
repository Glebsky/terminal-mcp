//! SPEC-022 FR-13 to FR-15: which model of which service gets the next request. Rules only: the
//! caller sends the request, gives the time and tells how it ended.
use std::collections::{BTreeMap, VecDeque};

/// How long a model or a service rests after a refusal (FR-14).
pub const PAUSE_MS: u64 = 45_000;
/// Requests of one consultation, the first one included (FR-14).
pub const ATTEMPTS: usize = 3;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;
/// When to ask again if only requests on their way fill the limit of answers.
const SOON_MS: u64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Quick,
    Review,
    Writing,
}

/// A model the owner allowed. Without `kinds` it is not marked for any task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    pub kinds: Vec<Kind>,
    /// Whether it calls tools; `None` when the owner did not say.
    pub tools: Option<bool>,
}

/// A service of the owner. A limit of 0 is no limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub id: String,
    pub models: Vec<Model>,
    pub per_minute: u32,
    pub per_hour: u32,
}

/// What is asked for. A named model, or a named service, is never replaced by another one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Want {
    pub kind: Option<Kind>,
    pub service: Option<String>,
    pub model: Option<String>,
    pub tools: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Target {
    pub service: String,
    pub model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Nothing the owner allowed fits, or everything that fits was tried.
    NoService,
    /// Everything that fits is paused or out of its limit until this time.
    Until(u64),
}

/// How a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Answered,
    /// 429 or 503: the model rests.
    ModelBusy,
    /// Out of money or quota: the whole service rests.
    ServiceSpent,
    /// Any other end; it is no answer and pauses nothing.
    Failed,
}

#[derive(Default)]
pub struct Router {
    models: BTreeMap<Target, u64>,
    services: BTreeMap<String, u64>,
    sent: BTreeMap<String, VecDeque<u64>>,
    answers: VecDeque<u64>,
    open: usize,
    consulting: bool,
}

/// When a window of `length` that already holds `times` takes one more, if it is full now.
fn full_until(times: &VecDeque<u64>, most: u32, length: u64, now: u64) -> Option<u64> {
    let most = usize::try_from(most).unwrap_or(usize::MAX);
    if most == 0 || times.len() < most {
        return None;
    }
    let free = times[times.len() - most].saturating_add(length);
    (free > now).then_some(free)
}

fn forget_old(times: &mut VecDeque<u64>, now: u64) {
    while times
        .front()
        .is_some_and(|at| at.saturating_add(HOUR_MS) <= now)
    {
        times.pop_front();
    }
}

impl Router {
    /// When `target` may be asked, if not now: its pause, the pause of its service and the limits
    /// of its service, whichever ends last.
    fn rests_until(&self, service: &Service, target: &Target, now: u64) -> Option<u64> {
        let sent = self.sent.get(&service.id);
        [
            self.models.get(target).copied(),
            self.services.get(&service.id).copied(),
            sent.and_then(|s| full_until(s, service.per_minute, MINUTE_MS, now)),
            sent.and_then(|s| full_until(s, service.per_hour, HOUR_MS, now)),
        ]
        .into_iter()
        .flatten()
        .filter(|until| *until > now)
        .max()
    }

    /// Chooses the target of one request and counts the request; every `Ok` is closed by one
    /// [`Router::end`]. `tried` holds the targets this consultation has already asked.
    pub fn begin(
        &mut self,
        services: &[Service],
        answers_per_hour: u32,
        want: &Want,
        tried: &[Target],
        now: u64,
    ) -> Result<Target, Refusal> {
        for sent in self.sent.values_mut() {
            forget_old(sent, now);
        }
        forget_old(&mut self.answers, now);

        let mut fitting: Vec<(u8, &Service, Target)> = Vec::new();
        for service in services {
            if want.service.as_ref().is_some_and(|id| *id != service.id) {
                continue;
            }
            for model in &service.models {
                if want.model.as_ref().is_some_and(|name| *name != model.name)
                    || (want.tools && model.tools == Some(false))
                {
                    continue;
                }
                let rank = match want.kind {
                    Some(kind) if model.kinds.contains(&kind) => 0,
                    Some(_) if !model.kinds.is_empty() => 2,
                    _ => 1,
                };
                let target = Target {
                    service: service.id.clone(),
                    model: model.name.clone(),
                };
                fitting.push((rank, service, target));
            }
        }
        // Stable: within a rank the order of the owner stays.
        fitting.sort_by_key(|(rank, ..)| *rank);

        let mut chosen = None;
        let mut free_at: Option<u64> = None;
        for (_, service, target) in fitting {
            match self.rests_until(service, &target, now) {
                Some(until) => free_at = Some(free_at.map_or(until, |f| f.min(until))),
                None if !tried.contains(&target) => {
                    chosen = Some(target);
                    break;
                }
                None => {}
            }
        }
        let Some(target) = chosen else {
            return Err(free_at.map_or(Refusal::NoService, Refusal::Until));
        };
        if tried.len() >= ATTEMPTS {
            return Err(Refusal::NoService);
        }
        if answers_per_hour > 0 {
            if let Some(until) = full_until(&self.answers, answers_per_hour, HOUR_MS, now) {
                return Err(Refusal::Until(until));
            }
            // A request on its way may become an answer; its end is not known, so ask again soon.
            let most = usize::try_from(answers_per_hour).unwrap_or(usize::MAX);
            if self.answers.len() + self.open >= most {
                return Err(Refusal::Until(now + SOON_MS));
            }
        }
        self.open += 1;
        self.sent
            .entry(target.service.clone())
            .or_default()
            .push_back(now);
        Ok(target)
    }

    pub fn end(&mut self, target: &Target, end: End, now: u64) {
        self.open = self.open.saturating_sub(1);
        match end {
            End::Answered => self.answers.push_back(now),
            End::ModelBusy => {
                self.models.insert(target.clone(), now + PAUSE_MS);
            }
            End::ServiceSpent => {
                self.services.insert(target.service.clone(), now + PAUSE_MS);
            }
            End::Failed => {}
        }
    }

    /// Takes the only place of a consultation; `false` means `BUSY` (FR-15).
    pub fn consult(&mut self) -> bool {
        !std::mem::replace(&mut self.consulting, true)
    }

    pub fn consulted(&mut self) {
        self.consulting = false;
    }

    /// The owner changed or removed the service: its pauses are over, its requests still count.
    pub fn renew(&mut self, service: &str) {
        self.services.remove(service);
        self.models.retain(|target, _| target.service != service);
    }

    /// When the pause of the service itself is over, if it rests now.
    pub fn paused(&self, service: &str, now: u64) -> Option<u64> {
        self.services.get(service).copied().filter(|u| *u > now)
    }
}
