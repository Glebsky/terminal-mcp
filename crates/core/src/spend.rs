//! SPEC-022 FR-3: what the subagents of one room spent and the limits the owner set. Pure rules:
//! the caller sends the requests and tells how each ended. A limit of 0 is no limit.
use std::collections::BTreeMap;

/// Workers at once in one room: by default and at most.
pub const WORKERS_DEFAULT: u64 = 3;
pub const WORKERS_MOST: u64 = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    pub calls: u64,
    pub tokens: u64,
    pub steps: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spent {
    /// Requests to a provider, the failed ones too.
    pub calls: u64,
    pub tokens: u64,
    pub steps: u64,
    /// Time the requests took together, in milliseconds.
    pub ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Worker {
    pub spent: Spent,
    pub running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The calls or the tokens are used up.
    Budget,
    /// The steps are used up, or enough workers run already.
    Limit,
    /// This worker does not run.
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    /// Of the whole room: the consultant and every worker together.
    pub room: Limits,
    /// Of each worker by itself.
    pub each_worker: Limits,
    pub workers_at_once: u64,
    pub spent: Spent,
    pub workers: BTreeMap<u64, Worker>,
}

impl Default for Ledger {
    fn default() -> Self {
        Self {
            room: Limits::default(),
            each_worker: Limits::default(),
            workers_at_once: WORKERS_DEFAULT,
            spent: Spent::default(),
            workers: BTreeMap::new(),
        }
    }
}

fn reached(spent: u64, limit: u64) -> bool {
    limit != 0 && spent >= limit
}

fn budget(spent: &Spent, limits: &Limits) -> Result<(), Refusal> {
    if reached(spent.calls, limits.calls) || reached(spent.tokens, limits.tokens) {
        return Err(Refusal::Budget);
    }
    Ok(())
}

/// What is left of a limit; `None` without one.
pub fn left(spent: u64, limit: u64) -> Option<u64> {
    (limit != 0).then(|| limit.saturating_sub(spent))
}

impl Ledger {
    fn running(&mut self, id: u64) -> Result<&mut Worker, Refusal> {
        self.workers
            .get_mut(&id)
            .filter(|w| w.running)
            .ok_or(Refusal::Stopped)
    }

    /// Before a request goes out, for the consultant (`None`) or a worker. The call counts at once,
    /// so that requests on their way cannot pass the limit together. Every `Ok` is closed by one
    /// `end` or `cancel`.
    pub fn begin(&mut self, worker: Option<u64>) -> Result<(), Refusal> {
        budget(&self.spent, &self.room)?;
        if let Some(id) = worker {
            let limits = self.each_worker;
            let worker = self.running(id)?;
            budget(&worker.spent, &limits)?;
            worker.spent.calls += 1;
        }
        self.spent.calls += 1;
        Ok(())
    }

    fn both(&mut self, worker: Option<u64>, change: impl Fn(&mut Spent)) {
        change(&mut self.spent);
        if let Some(worker) = worker.and_then(|id| self.workers.get_mut(&id)) {
            change(&mut worker.spent);
        }
    }

    /// The request ended, well or not. A worker stopped meanwhile still pays for it.
    pub fn end(&mut self, worker: Option<u64>, tokens: u64, ms: u64) {
        self.both(worker, |s| {
            s.tokens = s.tokens.saturating_add(tokens);
            s.ms = s.ms.saturating_add(ms);
        });
    }

    /// The request never went out.
    pub fn cancel(&mut self, worker: Option<u64>) {
        self.both(worker, |s| s.calls = s.calls.saturating_sub(1));
    }

    pub fn start(&mut self, id: u64) -> Result<(), Refusal> {
        let running = self.workers.values().filter(|w| w.running).count() as u64;
        if running >= self.workers_at_once.min(WORKERS_MOST) {
            return Err(Refusal::Limit);
        }
        self.workers.entry(id).or_default().running = true;
        Ok(())
    }

    pub fn stop(&mut self, id: u64) {
        if let Some(worker) = self.workers.get_mut(&id) {
            worker.running = false;
        }
    }

    /// Before a worker takes its next step.
    pub fn step(&mut self, id: u64) -> Result<(), Refusal> {
        let (all, limits) = (reached(self.spent.steps, self.room.steps), self.each_worker);
        let worker = self.running(id)?;
        if all || reached(worker.spent.steps, limits.steps) {
            return Err(Refusal::Limit);
        }
        worker.spent.steps += 1;
        self.spent.steps += 1;
        Ok(())
    }
}

/// Tokens of a text when the provider did not count them: four ASCII signs a token, two of any
/// other script, rounded up.
pub fn estimate(text: &str) -> u64 {
    let quarters: u64 = text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
    quarters.div_ceil(4)
}
