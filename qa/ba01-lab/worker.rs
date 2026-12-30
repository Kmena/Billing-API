//! Synthetic serial processor. The test harness supplies the issuer model.
//! Reservations and effects are counters only. No provider or I/O adapter.
#![cfg(all(test, feature = "lab"))]
#![forbid(unsafe_code)]

use crate::custody::Scope;
use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum Kind { Invoice, Ticket, Credit, Debit }

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Command {
    pub scope: Scope,
    pub kind: Kind,
    pub key: u16,
    pub content: u16, // Synthetic equality class, not a fiscal digest.
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Phase { Post, Query, Closed }
#[derive(Clone, Copy)]
pub enum Observation { Ack, Pending, Final }

#[derive(Debug, Eq, PartialEq)]
pub enum Error { Context, Conflict, Busy, Phase, Version, Fenced }
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Eq, PartialEq)]
pub struct Lease {
    owner: Rc<()>,
    job: u16,
    scope: Scope,
    version: u16,
    phase: Phase,
}

struct Record {
    command: Command,
    next: Phase,
    version: u16,
    posts: u16,
    queries: u16,
}

// Kept by the harness across simulated loss of the worker process.
#[derive(Default)]
pub struct Journal {
    jobs: BTreeMap<u16, Record>,
    commands: BTreeMap<(u16, Kind, u16), u16>,
}

pub struct Serial<'a> {
    journal: &'a mut Journal,
    allowed: BTreeMap<u16, Scope>,
    owner: Rc<()>,
    active: Option<Lease>,
}

impl<'a> Serial<'a> {
    pub fn start(journal: &'a mut Journal, scopes: &[Scope]) -> Result<Self> {
        let mut allowed = BTreeMap::<u16, Scope>::new();
        for scope in scopes {
            let issuer = scope.issuer;
            if !issuer.sandbox || [issuer.tenant, issuer.company, scope.app, scope.association].contains(&0)
                || allowed.values().any(|s| {
                    (s.issuer == issuer && s.app == scope.app)
                        || (s.app == scope.app && s.issuer.tenant != issuer.tenant)
                        || (s.issuer.company == issuer.company && s.issuer.tenant != issuer.tenant)
                })
                || allowed.insert(scope.association, *scope).is_some()
            {
                return Err(Error::Context);
            }
        }
        Ok(Self { journal, allowed, owner: Rc::new(()), active: None })
    }

    fn check(&self, scope: Scope) -> Result<()> {
        if self.allowed.get(&scope.association) == Some(&scope) { Ok(()) } else { Err(Error::Context) }
    }

    pub fn enqueue(&mut self, job: u16, command: Command) -> Result<u16> {
        self.check(command.scope)?;
        if job == 0 || command.key == 0 { return Err(Error::Context); }
        let key = (command.scope.association, command.kind, command.key);
        if let Some(id) = self.journal.commands.get(&key) {
            return if self.journal.jobs[id].command == command { Ok(*id) } else { Err(Error::Conflict) };
        }
        if self.journal.jobs.contains_key(&job) { return Err(Error::Conflict); }
        self.journal.jobs.insert(job, Record {
            command, next: Phase::Post, version: 0, posts: 0, queries: 0,
        });
        self.journal.commands.insert(key, job);
        Ok(job)
    }

    pub fn reserve(&mut self, scope: Scope, job: u16, phase: Phase, version: u16) -> Result<Lease> {
        self.check(scope)?;
        if self.active.is_some() { return Err(Error::Busy); }
        let row = self.journal.jobs.get_mut(&job).ok_or(Error::Context)?;
        if row.command.scope != scope { return Err(Error::Context); }
        if row.next != phase || phase == Phase::Closed { return Err(Error::Phase); }
        if row.version.checked_add(1) != Some(version) { return Err(Error::Version); }
        row.version = version;
        // Reservation is the uncertainty boundary. Even if the reply is
        // lost, the next authorized action is an inquiry, never a replay.
        row.next = Phase::Query;
        if phase == Phase::Post { row.posts += 1; } else { row.queries += 1; }
        let lease = Lease { owner: Rc::clone(&self.owner), job, scope, version, phase };
        self.active = Some(lease.clone());
        Ok(lease)
    }

    pub fn complete(&mut self, lease: &Lease, result: Observation) -> Result<()> {
        self.check(lease.scope)?;
        if !Rc::ptr_eq(&lease.owner, &self.owner) || self.active.as_ref() != Some(lease) {
            return Err(Error::Fenced);
        }
        let row = self.journal.jobs.get_mut(&lease.job).ok_or(Error::Context)?;
        if row.command.scope != lease.scope || row.version != lease.version {
            return Err(Error::Fenced);
        }
        match (lease.phase, result) {
            (Phase::Post, Observation::Ack) | (Phase::Query, Observation::Pending) => (),
            (Phase::Query, Observation::Final) => row.next = Phase::Closed,
            _ => return Err(Error::Phase),
        }
        self.active = None;
        Ok(())
    }

    pub fn counts(&self, scope: Scope, job: u16) -> Result<(u16, u16, bool)> {
        self.check(scope)?;
        let row = self.journal.jobs.get(&job).ok_or(Error::Context)?;
        if row.command.scope != scope { return Err(Error::Context); }
        Ok((row.posts, row.queries, row.next == Phase::Closed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custody::Issuer;

    const A: Scope = Scope {
        issuer: Issuer { tenant: 1, company: 1, sandbox: true }, app: 1, association: 1,
    };
    const B: Scope = Scope { app: 2, association: 2, ..A };
    const CMD: Command = Command { scope: A, kind: Kind::Invoice, key: 1, content: 9 };

    #[test]
    fn namespace_and_context() {
        let mut journal = Journal::default();
        let wrong = Scope { issuer: Issuer { sandbox: false, ..A.issuer }, ..A };
        assert!(Serial::start(&mut journal, &[wrong]).is_err());
        assert!(Serial::start(&mut journal, &[A,A]).is_err());
        let mut worker = Serial::start(&mut journal, &[A,B]).unwrap();
        assert_eq!(worker.enqueue(1,CMD), Ok(1));
        assert_eq!(worker.enqueue(9,CMD), Ok(1));
        assert_eq!(worker.enqueue(9,Command { content: 7, ..CMD }), Err(Error::Conflict));
        assert_eq!(worker.enqueue(2,Command { scope: B, ..CMD }), Ok(2));
        for (id,kind) in [(3,Kind::Ticket),(4,Kind::Credit),(5,Kind::Debit)] {
            assert_eq!(worker.enqueue(id,Command { kind, ..CMD }), Ok(id));
        }
        for scope in [wrong,B,Scope { app: 2, ..A },
            Scope { issuer: Issuer { tenant: 2, ..A.issuer }, ..A },
            Scope { issuer: Issuer { company: 2, ..A.issuer }, ..A }] {
            assert!(matches!(worker.reserve(scope,1,Phase::Post,1), Err(Error::Context)));
            assert_eq!(worker.counts(scope,1), Err(Error::Context));
        }
    }

    #[test]
    fn serial_fence_and_terminal_processing() {
        let mut journal = Journal::default();
        let mut worker = Serial::start(&mut journal, &[A,B]).unwrap();
        worker.enqueue(1,CMD).unwrap();
        worker.enqueue(2,Command { scope: B, ..CMD }).unwrap();
        assert!(matches!(worker.reserve(A,1,Phase::Post,2), Err(Error::Version)));
        let first = worker.reserve(A,1,Phase::Post,1).unwrap();
        assert!(matches!(worker.reserve(B,2,Phase::Post,1), Err(Error::Busy)));
        assert_eq!(worker.complete(&first,Observation::Final), Err(Error::Phase));
        worker.complete(&first,Observation::Ack).unwrap();
        assert!(matches!(worker.reserve(A,1,Phase::Post,2), Err(Error::Phase)));
        let second = worker.reserve(A,1,Phase::Query,2).unwrap();
        assert_eq!(worker.complete(&first,Observation::Ack), Err(Error::Fenced));
        worker.complete(&second,Observation::Pending).unwrap();
        let third = worker.reserve(A,1,Phase::Query,3).unwrap();
        worker.complete(&third,Observation::Final).unwrap();
        assert!(matches!(worker.reserve(A,1,Phase::Query,4), Err(Error::Phase)));
        assert_eq!(worker.counts(A,1), Ok((1,2,true)));
        assert_eq!(worker.counts(B,2), Ok((0,0,false)));
    }

    #[test]
    fn independent_processors_cannot_finish_the_others_reservation() {
        let mut first = Journal::default();
        let mut second = Journal::default();
        let mut one = Serial::start(&mut first,&[A]).unwrap();
        let mut two = Serial::start(&mut second,&[A]).unwrap();
        one.enqueue(1,CMD).unwrap();
        two.enqueue(1,CMD).unwrap();
        let original = one.reserve(A,1,Phase::Post,1).unwrap();
        let unrelated = two.reserve(A,1,Phase::Post,1).unwrap();
        assert_eq!(one.complete(&unrelated,Observation::Ack),Err(Error::Fenced));
        assert_eq!(one.complete(&original,Observation::Ack),Ok(()));
    }

    #[test]
    fn lost_ack_restart_and_revocation() {
        let mut journal = Journal::default();
        let lost = {
            let mut worker = Serial::start(&mut journal, &[A,B]).unwrap();
            worker.enqueue(1,CMD).unwrap();
            worker.reserve(A,1,Phase::Post,1).unwrap()
        };
        let mut suspended = Serial::start(&mut journal, &[B]).unwrap();
        assert!(matches!(suspended.reserve(A,1,Phase::Query,2), Err(Error::Context)));
        assert_eq!(suspended.enqueue(2,CMD), Err(Error::Context));
        let mut recovered = Serial::start(&mut journal, &[A]).unwrap();
        assert_eq!(recovered.enqueue(2,CMD), Ok(1));
        assert!(matches!(recovered.reserve(A,1,Phase::Post,2), Err(Error::Phase)));
        assert!(matches!(recovered.reserve(A,1,Phase::Query,1), Err(Error::Version)));
        let lease = recovered.reserve(A,1,Phase::Query,2).unwrap();
        assert_eq!(recovered.complete(&lost,Observation::Ack), Err(Error::Fenced));
        recovered.complete(&lease,Observation::Final).unwrap();
        assert_eq!(recovered.counts(A,1), Ok((1,1,true)));
    }
}

#[cfg(any(ba01_trace, ba01_joint))]
pub(crate) mod trace {
    use super::*;
    use crate::custody::Issuer;
    use std::collections::BTreeSet;
    #[cfg(not(ba01_joint))]
    use std::io::Read;

    fn bounded(value: &str, max: u16) -> u16 {
        let n = value.parse::<u16>().expect("ordinal");
        assert!((1..=max).contains(&n) && value == n.to_string());
        n
    }

    pub(crate) fn parse(raw: &str) -> (Vec<Scope>, BTreeMap<u16,Scope>, Vec<(Scope,u16,Phase,u16)>) {
        assert!(raw.len() <= 2048 && raw.ends_with('\n') && !raw.contains('\r'));
        let mut turns = Vec::new();
        let mut scopes = BTreeMap::new();
        let mut assignments = BTreeMap::new();
        let mut rotation = Vec::new();
        for (index,line) in raw.lines().enumerate() {
            let fields:Vec<_> = line.split('|').collect();
            assert_eq!(fields.len(),7);
            let scope = Scope {
                issuer: Issuer {tenant: bounded(fields[0],2), company: bounded(fields[1],4), sandbox:true},
                app: bounded(fields[2],4),
                association: bounded(fields[3],8),
            };
            let job = bounded(fields[4],8);
            let phase = match fields[5] {
                "POST" => Phase::Post, "QUERY" => Phase::Query, _ => panic!("phase"),
            };
            let version = bounded(fields[6],3);
            if index < 4 { rotation.push(scope.issuer.company); }
            assert_eq!(rotation[index % 4],scope.issuer.company);
            assert!(*scopes.entry(scope.association).or_insert(scope) == scope);
            assert!(*assignments.entry(job).or_insert(scope) == scope);
            turns.push((scope,job,phase,version));
        }
        assert_eq!(turns.len(),24);
        assert_eq!(rotation.iter().collect::<BTreeSet<_>>().len(),4);
        assert_eq!(scopes.len(),8);
        assert_eq!(assignments.len(),8);
        let roster:Vec<_> = scopes.into_values().collect();
        for tenant in 1..=2 {
            let own:Vec<_> = roster.iter().filter(|s|s.issuer.tenant==tenant).collect();
            assert_eq!(own.len(),4);
            assert_eq!(own.iter().map(|s|s.app).collect::<BTreeSet<_>>().len(),2);
            assert_eq!(own.iter().map(|s|s.issuer.company).collect::<BTreeSet<_>>().len(),2);
        }
        (roster, assignments, turns)
    }

    #[test]
    fn postgres_turns() {
        #[cfg(ba01_joint)]
        let raw = &crate::sections()[1];
        #[cfg(not(ba01_joint))]
        let mut raw = String::new();
        #[cfg(not(ba01_joint))]
        std::io::stdin().lock().take(2049).read_to_string(&mut raw).expect("aggregate input");
        let (roster,assignments,turns) = parse(&raw);
        let mut journal = Journal::default();
        let mut worker = Serial::start(&mut journal,&roster).unwrap();
        for (&job,&scope) in &assignments {
            assert_eq!(worker.enqueue(job,Command{scope,kind:Kind::Invoice,key:1,content:1}),Ok(job));
        }
        for (scope,job,phase,version) in turns {
            let lease = worker.reserve(scope,job,phase,version).unwrap();
            // worker08.py fixes the synthetic observations by version.
            // No acknowledgment was received for v1. Lose all process-local
            // state, retaining the reservation and its uncertain phase only.
            match version {
                1 => {
                    drop(worker);
                    worker = Serial::start(&mut journal,&roster).unwrap();
                    assert_eq!(worker.complete(&lease,Observation::Ack),Err(Error::Fenced));
                }
                2 => worker.complete(&lease,Observation::Pending).unwrap(), // 503
                3 => worker.complete(&lease,Observation::Final).unwrap(),   // 200
                _ => unreachable!(),
            }
        }
        for (job,scope) in assignments {
            assert_eq!(worker.counts(scope,job),Ok((1,2,true)));
        }
    }
}
