//! Integrated synthetic rehearsal only. Compile with --test --cfg ba01_joint
//! --cfg 'feature="lab"'. Input is the bounded, anonymous projection from QQ.
#![cfg(all(test, feature = "lab", ba01_joint))]
#![forbid(unsafe_code)]

mod custody;
mod ownership;
mod reads;
mod worker;

use std::{collections::{BTreeMap,BTreeSet}, io::Read, sync::OnceLock};
use custody::{Binding, Issuer, Lab, Purpose, Role, Scope};
use worker::{Command, Journal, Kind, Observation, Phase, Serial};

// joint08.py verifies this exact policy before writing anonymous ordinals.
const RIGHTS: &[&str] = &["emit","read_own","download","correct","transport"];

#[derive(Clone,Copy)]
struct Actor {
    scope: Scope,
    id: u16,
    point: u16,
    version: u16,
}

fn sections() -> &'static [String; 3] {
    static DATA: OnceLock<[String; 3]> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut raw = String::new();
        std::io::stdin().lock().take(4097).read_to_string(&mut raw).expect("invalid input");
        assert!(raw.len() <= 4096 && raw.is_ascii() && raw.ends_with('\n') && !raw.contains('\r'));
        let mut rows = raw.split_inclusive('\n');
        let parts = [12,24,26].map(|count| rows.by_ref().take(count).collect::<String>());
        assert!(rows.next().is_none());
        parts
    })
}

fn actors(data: &str, roster: &[Scope]) -> Option<Vec<Actor>> {
    let mut list = Vec::new();
    let mut ids = BTreeSet::new();
    let mut points = BTreeMap::new();
    for row in data.lines() {
        let mut fields = row.split('|');
        let mut read = |max: u16| {
            let s = fields.next()?;
            let n = s.parse::<u16>().ok()?;
            ((1..=max).contains(&n) && n.to_string() == s).then_some(n)
        };
        let issuer = Issuer { tenant: read(2)?, company: read(4)?, sandbox: true };
        let scope = Scope { issuer, app: read(4)?, association: read(8)? };
        let actor = Actor { scope, id: read(12)?, point: read(4)?, version: read(1)? };
        if fields.next().is_some() || !ids.insert(actor.id) || !roster.contains(&scope)
            || *points.entry(issuer).or_insert(actor.point) != actor.point {
            return None;
        }
        list.push(actor);
    }
    if list.len() != 12 || points.values().collect::<BTreeSet<_>>().len() != 4
        || !roster.iter().all(|s| (1..=2).contains(&list.iter().filter(|a| a.scope == *s).count())) {
        return None;
    }
    Some(list)
}

// Fixture administrators are synthetic ordinals disjoint from all 12 users.
// Each technical principal has a distinct use-only binding per purpose.
fn provision(actors: &[Actor]) -> Lab {
    let mut bindings = Vec::new();
    let mut admins = Vec::new();
    let mut issuers = BTreeSet::new();
    for a in actors {
        let initial = issuers.insert(a.scope.issuer);
        for (offset,purpose) in [(0,Purpose::Sign),(1,Purpose::Session)] {
            bindings.push(Binding {
                actor: a.id*2+offset, scope: a.scope, role: Role::Use, purpose, expires: 10,
            });
            if initial {
                let admin = Binding {
                    actor: 100+a.scope.issuer.company*2+offset, scope: a.scope,
                    role: Role::Administer, purpose, expires: 10,
                };
                admins.push(admin);
                bindings.push(admin);
            }
        }
    }
    let mut lab = Lab::new(&bindings).unwrap();
    for b in admins {
        lab.install(b.actor,b.scope,b.purpose,0,1,10).unwrap();
    }
    lab.advance(1).unwrap();
    lab
}

#[test]
fn reject_inconsistent_bindings() {
    let [input,trace,_] = sections();
    let (roster,_,_) = worker::trace::parse(trace);
    let mut fields = input.lines().next().unwrap().split('|').collect::<Vec<_>>();
    let rest = input.split_once('\n').unwrap().1;
    for (column,value) in [(0,"0"),(1,"5"),(2,"0"),(3,"9"),(4,"13"),(5,"0"),(6,"2")] {
        let old = fields[column];
        fields[column] = value;
        assert!(actors(&format!("{}\n{rest}",fields.join("|")),&roster).is_none());
        fields[column] = old;
    }
    assert!(actors(rest,&roster).is_none());
}

#[test]
fn end_to_end_synthetic() {
    let [bindings,trace,counts] = sections();
    let (roster,jobs,turns) = worker::trace::parse(trace);
    let principals = actors(bindings,&roster).expect("binding mismatch");
    let mut vault = provision(&principals);
    let mut journal = Journal::default();
    let mut worker = Serial::start(&mut journal,&roster).unwrap();
    let mut owners = BTreeMap::new();
    let mut replays = 0;
    for a in &principals {
        let job = *jobs.iter().find(|(_,scope)| **scope == a.scope).unwrap().0;
        ownership::decide(a,"emit",None).unwrap();
        assert_eq!(ownership::decide(a,"admin",None), Err("operation"));
        let command = Command { scope: a.scope, kind: Kind::Invoice, key: 1, content: 1 };
        let replay = owners.contains_key(&job);
        let proposed = if replay { job+100 } else { job };
        assert_eq!(worker.enqueue(proposed,command),Ok(job));
        if replay {
            replays += 1;
            continue;
        }
        let handle = vault.resolve(a.id*2,a.scope,Purpose::Sign).unwrap();
        assert_eq!(vault.exercise(a.id*2+1,a.scope,Purpose::Session,&handle),Err(custody::Denied::Scope));
        vault.exercise(a.id*2,a.scope,Purpose::Sign,&handle).unwrap();
        owners.insert(job,*a);
    }
    assert_eq!((owners.len(),replays),(8,4));

    let mut responses = BTreeMap::new();
    for (scope,job,phase,version) in turns {
        let a = owners[&job];
        assert!(scope == a.scope && RIGHTS.contains(&"transport"));
        let session = vault.resolve(a.id*2+1,scope,Purpose::Session).unwrap();
        let lease = worker.reserve(scope,job,phase,version).unwrap();
        vault.exercise(a.id*2+1,scope,Purpose::Session,&session).unwrap();
        match (phase,version) {
            (Phase::Post,1) => {
                drop(worker); // lost acknowledgment, no second submission
                worker = Serial::start(&mut journal,&roster).unwrap();
                assert_eq!(worker.complete(&lease,Observation::Ack),Err(worker::Error::Fenced));
                assert!(matches!(worker.reserve(scope,job,Phase::Post,2),Err(worker::Error::Phase)));
            }
            (Phase::Query,2) => worker.complete(&lease,Observation::Pending).unwrap(),
            (Phase::Query,3) => {
                worker.complete(&lease,Observation::Final).unwrap();
                assert_eq!(worker.counts(scope,job),Ok((1,2,true)));
                assert!(responses.insert(job,a).is_none());
            }
            _ => panic!("invalid transition"),
        }
    }
    assert_eq!(responses.len(),8);
    let mut own = 0;
    let mut denied = 0;
    for a in &principals {
        for (&job,source) in &responses {
            let decision = ownership::decide(a,"download",Some(source));
            if a.scope == source.scope {
                ownership::decide(a,"read_own",Some(source)).unwrap();
                decision.unwrap();
                assert_eq!(worker.counts(a.scope,job),Ok((1,2,true)));
                own += 1;
            } else {
                assert_eq!(worker.counts(a.scope,job),Err(worker::Error::Context));
                if a.scope.issuer == source.scope.issuer {
                    assert_eq!(decision,Err("source_read"));
                    denied += 1;
                } else {
                    assert_eq!(decision,Err("owner"));
                }
            }
        }
    }
    reads::inspect(counts).unwrap();
    // Independent SQL totals for own and cross-application response reads.
    assert!(counts.lines().any(|r| r == format!("R07|{own}|{own}|0")));
    assert!(counts.lines().any(|r| r == format!("R23|{denied}|0|0")));
}
