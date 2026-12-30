//! Pre-claim capacity for one isolated LAB scheduler and one simulator destination.
//!
//! Input is a bounded, complete snapshot of scheduling hints (not executable
//! orders). The caller must still acquire and fence the exact durable lease,
//! check authority and handle an unknown outcome. A permit is neither a
//! PostgreSQL lock nor evidence of a fiscal operation or a successful turn.
//! No task, connection, timer or durable queue is created per issuer.
#![forbid(unsafe_code)]

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};
use tokio::{sync::watch, task::JoinHandle};
use uuid::Uuid;

#[cfg(test)]
#[path = "admission_tests.rs"]
mod tests;

#[derive(Clone, Copy, Eq, PartialEq)]
#[repr(usize)]
pub enum Resource {
    M2m,
    Xml,
    Xsd,
    Sign,
    Token,
    Post,
    Query,
    Verify,
    Persist,
}

pub const RESOURCES: usize = Resource::Persist as usize + 1;

impl Resource {
    fn network(self) -> bool {
        matches!(self, Self::Token | Self::Post | Self::Query)
    }

    fn closing(self) -> bool {
        matches!(self, Self::Verify | Self::Persist)
    }

    fn urgent(self) -> bool {
        self == Self::Query || self.closing()
    }
}

/// No defaults for production or installation-wide quotas. These values
/// describe a single local share only, even when more replicas exist.
#[derive(Clone, Copy)]
pub struct Limits {
    pub slots: usize,
    pub company: usize,
    pub application: usize,
    pub resources: [usize; RESOURCES],
    pub network: usize,
    pub query_reserve: usize,
    pub closing_reserve: usize,
    pub bytes: usize,
    pub batch: usize,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub struct Issuer {
    pub tenant: Uuid,
    pub company: Uuid,
}

#[derive(Clone, Copy)]
pub struct Hint {
    pub issuer: Issuer,
    pub application: Uuid,
    pub job: Uuid,
    pub resource: Resource,
    /// Derived from the SQL horizon by the caller. Never used to grant authority.
    pub due: Instant,
    /// Maximum bytes held during this phase, supplied before loading any body.
    pub bytes: usize,
}

impl Hint {
    fn consumer(self) -> (Uuid, Uuid) {
        (self.issuer.tenant, self.application)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Error {
    Limits,
    InvalidSnapshot,
    Draining,
    NoCapacity(Skips),
}

/// First admission constraint per excluded hint. Other eligible candidates
/// are alternatives for a future turn, never counted as skipped offers.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct Skips {
    pub future: usize,
    pub active_job: usize,
    pub full: usize,
    pub reserved: usize,
    pub resource: usize,
    pub network: usize,
    pub company: usize,
    pub application: usize,
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Occupancy {
    pub active: usize,
    pub bytes: usize,
    pub resources: [usize; RESOURCES],
    pub network: usize,
    pub draining: bool,
}

#[derive(Default)]
struct State {
    usage: Occupancy,
    jobs: BTreeSet<Uuid>,
    companies: BTreeMap<Issuer, usize>,
    consumers: BTreeMap<(Uuid, Uuid), usize>,
    // Only cursors of issuers/applications still in the input snapshot survive.
    // Freeze the eligible cohort when a round opens. Fresh arrivals cannot
    // repeatedly jump ahead of continuously eligible issuers.
    remaining: BTreeSet<Issuer>,
    last_tenant: Option<Uuid>,
    last_app: BTreeMap<Issuer, Uuid>,
    last_urgent: BTreeSet<(Issuer, Uuid)>,
}

fn decrease<K: Ord>(map: &mut BTreeMap<K, usize>, key: K) {
    if let Some(n) = map.get_mut(&key) {
        *n -= 1;
        if *n == 0 {
            map.remove(&key);
        }
    }
}

struct Core {
    state: Mutex<State>,
    limits: Limits,
    changed: watch::Sender<()>,
}

impl Core {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poison| {
            let mut state = poison.into_inner();
            state.usage.draining = true;
            state
        })
    }

    fn excluded<'a>(&self, state: &State, h: Hint, now: Instant, skip: &'a mut Skips) -> Option<&'a mut usize> {
        let lim = &self.limits;
        let u = &state.usage;
        let r = h.resource;
        if h.due > now {
            return Some(&mut skip.future);
        }
        if state.jobs.contains(&h.job) {
            return Some(&mut skip.active_job);
        }
        if u.active >= lim.slots {
            return Some(&mut skip.full);
        }
        if state.companies.get(&h.issuer).copied().unwrap_or(0) >= lim.company {
            return Some(&mut skip.company);
        }
        if state.consumers.get(&h.consumer()).copied().unwrap_or(0) >= lim.application {
            return Some(&mut skip.application);
        }
        if u.resources[r as usize] >= lim.resources[r as usize] {
            return Some(&mut skip.resource);
        }
        if h.bytes > lim.bytes - u.bytes {
            return Some(&mut skip.bytes);
        }
        let queries = u.resources[Resource::Query as usize];
        let closing = u.resources[Resource::Verify as usize] + u.resources[Resource::Persist as usize];
        let leave_queries = if r == Resource::Query { 0 } else { lim.query_reserve.saturating_sub(queries) };
        let leave_closing = if r.closing() { 0 } else { lim.closing_reserve.saturating_sub(closing) };
        if lim.slots - u.active <= leave_queries + leave_closing {
            return Some(&mut skip.reserved);
        }
        if r.network() && lim.network - u.network <= leave_queries {
            return Some(&mut skip.network);
        }
        None
    }
}

#[derive(Clone)]
pub struct Admission(Arc<Core>);

/// Only let callers await a change. A borrowed watch value held over
/// admission/release would otherwise be able to block the producer.
pub struct Wake(watch::Receiver<()>);

impl Wake {
    pub async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        self.0.changed().await
    }
}

/// Non-cloneable. Hold across the *actual* work, including any blocking
/// operation that may outlive an async caller. Lease expiry does not free it.
#[must_use]
pub struct Permit {
    core: Arc<Core>,
    hint: Hint,
    skipped: Skips,
}

impl Admission {
    pub fn new(limits: Limits) -> Result<Self, Error> {
        let l = limits;
        if [l.batch, l.slots, l.company, l.application, l.network, l.bytes].contains(&0)
            || l.resources.contains(&0)
            || l.network > l.slots
            || l.query_reserve >= l.network
            || l.closing_reserve >= l.slots - l.query_reserve
        {
            return Err(Error::Limits);
        }
        Ok(Self(Arc::new(Core {
            state: Mutex::new(State::default()),
            limits,
            changed: watch::channel(()).0,
        })))
    }

    /// Arm before checking capacity. A wake only means "take a new snapshot".
    /// Due times and new work are separate signals from the durable scheduler.
    pub fn subscribe(&self) -> Wake {
        Wake(self.0.changed.subscribe())
    }

    pub fn occupancy(&self) -> Occupancy {
        self.0.lock().usage
    }

    /// No await, SQL, XML or partial permits. A blocked issuer cannot hold
    /// a resource while waiting for a second one or prevent a different turn.
    pub fn try_admit(&self, now: Instant, candidates: &[Hint]) -> Result<Permit, Error> {
        if candidates.len() > self.0.limits.batch {
            return Err(Error::InvalidSnapshot);
        }
        let mut jobs = BTreeSet::new();
        let mut companies = BTreeSet::new();
        let mut apps = BTreeSet::new();
        for h in candidates {
            if h.bytes == 0 || h.job.is_nil() || h.application.is_nil()
                || h.issuer.company.is_nil() || h.issuer.tenant.is_nil() || !jobs.insert(h.job)
            {
                return Err(Error::InvalidSnapshot);
            }
            companies.insert(h.issuer);
            apps.insert((h.issuer, h.application));
        }
        let mut s = self.0.lock();
        if s.usage.draining {
            return Err(Error::Draining);
        }
        s.remaining.retain(|i| companies.contains(i));
        s.last_app.retain(|i, _| companies.contains(i));
        s.last_urgent.retain(|a| apps.contains(a));

        let mut skipped = Skips::default();
        let mut ready = BTreeSet::new();
        let choice = candidates.iter().copied().filter(|&h| {
            if let Some(count) = self.0.excluded(&s, h, now, &mut skipped) {
                *count += 1;
                return false;
            }
            ready.insert(h.issuer);
            true
        }).min_by_key(|h| {
            let i = h.issuer;
            let previous = s.last_app.get(&i);
            // First rotate issuers of equal weight, interleaving tenants.
            // Then cycle applications within this issuer. Reconciliation can
            // leapfrog an older class only once per issuer/application.
            (
                !s.remaining.contains(&i),
                Some(i.tenant) <= s.last_tenant,
                i,
                Some(&h.application) <= previous,
                h.application,
                s.last_urgent.contains(&(i,h.application)) == h.resource.urgent(),
                h.due,
                h.job,
            )
        }).ok_or(Error::NoCapacity(skipped))?;

        let i = choice.issuer;
        if !s.remaining.contains(&i) {
            // Any remaining old members are currently blocked. Do not
            // idle available capacity or wait for an external outcome.
            s.remaining = ready;
        }
        s.remaining.remove(&i);
        s.last_tenant = Some(i.tenant);
        s.last_app.insert(i, choice.application);
        if choice.resource.urgent() {
            s.last_urgent.insert((i, choice.application));
        } else {
            s.last_urgent.remove(&(i, choice.application));
        }
        s.jobs.insert(choice.job);
        *s.companies.entry(i).or_default() += 1;
        *s.consumers.entry(choice.consumer()).or_default() += 1;
        s.usage.active += 1;
        s.usage.resources[choice.resource as usize] += 1;
        s.usage.network += usize::from(choice.resource.network());
        s.usage.bytes += choice.bytes;
        Ok(Permit { core: self.0.clone(), hint: choice, skipped })
    }

    /// One-way fence. Cancellation of the waiter cannot reopen admissions.
    pub fn close(&self) {
        self.0.lock().usage.draining = true;
        self.0.changed.send_replace(());
    }

    pub async fn drain(&self) {
        let mut wake = self.subscribe();
        self.close();
        while self.occupancy().active != 0 {
            // self keeps the sender alive. Only actual release settles debt.
            let _ = wake.changed().await;
        }
    }
}

impl Permit {
    pub fn hint(&self) -> Hint {
        self.hint
    }

    pub fn skipped(&self) -> Skips {
        self.skipped
    }

    /// Move ownership to the blocking task *before* scheduling it. Dropping
    /// the JoinHandle or aborting its waiter does not refund live work.
    pub fn spawn_blocking<T: Send + 'static>(
        self, work: impl FnOnce(Hint) -> T + Send + 'static,
    ) -> JoinHandle<T> {
        tokio::task::spawn_blocking(move || {
            let result = work(self.hint);
            drop(self);
            result
        })
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut s = self.core.lock();
        let h = self.hint;
        s.jobs.remove(&h.job);
        decrease(&mut s.companies, h.issuer);
        decrease(&mut s.consumers, h.consumer());
        s.usage.active -= 1;
        s.usage.resources[h.resource as usize] -= 1;
        s.usage.network -= usize::from(h.resource.network());
        s.usage.bytes -= h.bytes;
        drop(s);
        self.core.changed.send_replace(());
    }
}
