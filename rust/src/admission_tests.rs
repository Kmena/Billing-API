use super::*;
use Resource::*;
use std::time::Duration;
use tokio::sync::{Barrier, oneshot};

fn limits(n: usize) -> Limits {
    Limits {
        slots: n, company: n, application: n, network: n,
        query_reserve: 0, closing_reserve: 0, resources: [n; RESOURCES],
        bytes: 128, batch: 64,
    }
}

fn hint(now: Instant, company: u128, app: u128, job: u128, resource: Resource) -> Hint {
    Hint {
        issuer: Issuer { tenant: Uuid::from_u128(1), company: Uuid::from_u128(company) },
        application: Uuid::from_u128(app),
        job: Uuid::from_u128(job),
        resource, due: now, bytes: 1,
    }
}

fn denied(g: &Admission, t: Instant, batch: &[Hint]) -> Skips {
    match g.try_admit(t, batch) {
        Err(Error::NoCapacity(s)) => s,
        _ => panic!("expected backpressure"),
    }
}

#[test]
fn malformed_or_partial_input_acquires_nothing() {
    let t = Instant::now();
    let item = hint(t, 1, 1, 1, Xml);
    for bad in [limits(0), Limits { batch: 0, ..limits(1) },
                Limits { query_reserve: 1, ..limits(1) },
                Limits { closing_reserve: 1, query_reserve: 1, ..limits(2) },
                Limits { network: 3, ..limits(2) }] {
        assert!(matches!(Admission::new(bad), Err(Error::Limits)));
    }
    let g = Admission::new(Limits { batch: 2, ..limits(1) }).unwrap();
    for batch in [vec![item, item], vec![item; 3], vec![Hint { bytes: 0, ..item }],
                  vec![Hint { application: Uuid::nil(), ..item }]] {
        assert!(matches!(g.try_admit(t, &batch), Err(Error::InvalidSnapshot)));
    }
    assert_eq!(g.occupancy(), Occupancy::default());
}

#[test]
fn resource_and_memory_saturation_skip_a_blocked_head() {
    let t = Instant::now();
    for limited in [M2m, Xml, Xsd, Sign, Token, Post, Query, Verify, Persist] {
        let mut cfg = limits(4);
        cfg.resources[limited as usize] = 1;
        let g = Admission::new(cfg).unwrap();
        let a = hint(t, 1, 1, 1, limited);
        let first = g.try_admit(t, &[a]).unwrap();
        let other = if limited == Sign { Xsd } else { Sign };
        let candidates = [
            a,
            hint(t, 2, 2, 2, limited),
            Hint { bytes: usize::MAX, ..hint(t, 3, 3, 3, other) },
            hint(t, 4, 4, 4, other),
        ];
        let admitted = g.try_admit(t, &candidates).unwrap();
        assert_eq!(admitted.hint().job.as_u128(), 4);
        assert_eq!(admitted.skipped(), Skips { active_job: 1, resource: 1, bytes: 1, ..Skips::default() });
        assert_eq!(g.occupancy().bytes, 2);
        drop((first,admitted));
        assert_eq!(g.occupancy(), Occupancy::default());
    }
}

#[test]
fn protected_query_and_completion_do_not_oversubscribe_network() {
    let t = Instant::now();
    let g = Admission::new(Limits { network: 2, query_reserve: 1, closing_reserve: 1, ..limits(4) }).unwrap();
    let a = g.try_admit(t, &[hint(t,1,1,1,Post)]).unwrap();
    assert_eq!(denied(&g,t,&[hint(t,2,2,2,Token)]).network, 1);
    let b = g.try_admit(t,&[hint(t,2,2,2,Xml)]).unwrap();
    assert_eq!(denied(&g,t,&[hint(t,3,3,3,Xsd)]).reserved, 1);
    let c = g.try_admit(t,&[hint(t,3,3,3,Query)]).unwrap();
    assert_eq!(denied(&g,t,&[hint(t,4,4,4,Sign)]).reserved, 1);
    let d = g.try_admit(t,&[hint(t,4,4,4,Persist)]).unwrap();
    assert_eq!((g.occupancy().active,g.occupancy().network), (4,2));
    drop((a,b,c,d));
    assert_eq!(g.occupancy(),Occupancy::default());
}

#[test]
fn company_and_application_are_separate_and_scoped() {
    let t = Instant::now();
    let g = Admission::new(Limits { company: 1, application: 1, ..limits(4) }).unwrap();
    let a = g.try_admit(t, &[hint(t,1,1,1,Sign)]).unwrap();
    let mut different_tenant = hint(t,3,1,4,Sign);
    different_tenant.issuer.tenant = Uuid::from_u128(2);
    let b = g.try_admit(t,&[hint(t,1,2,2,Xsd),hint(t,2,1,3,Post),different_tenant]).unwrap();
    assert_eq!(b.hint().job.as_u128(),4);
    assert_eq!((b.skipped().company,b.skipped().application),(1,1));
    drop((a,b));
    assert_eq!(g.occupancy().active,0);
}

#[test]
fn blocked_application_yields_then_rejoins_rotation() {
    let t = Instant::now();
    let g = Admission::new(Limits { application: 1, ..limits(3) }).unwrap();
    let active = g.try_admit(t,&[hint(t,1,2,1,Xml)]).unwrap();
    let mut batch = [hint(t,1,2,2,Xml),hint(t,1,3,3,Xml),hint(t,1,1,4,Sign)];
    for app in [3,1,3,1] {
        let p = g.try_admit(t,&batch).unwrap();
        assert_eq!(p.hint().application.as_u128(),app);
        assert_eq!(p.skipped().application,1);
        batch.reverse();
    }
    drop(active);
    for app in [2,3,1,2] {
        let p = g.try_admit(t,&batch).unwrap();
        assert_eq!(p.hint().application.as_u128(),app);
    }
}

#[test]
fn local_turns_interleave_tenants_and_ignore_order_multiplicity() {
    let t = Instant::now();
    let g = Admission::new(limits(1)).unwrap();
    let mut h: Vec<_> = (1..=18).map(|j|hint(t,1,1,j,Post)).collect();
    for i in 2..=4 {
        let mut a = hint(t,i,i,i+20,Post);
        if i>=3 { a.issuer.tenant = Uuid::from_u128(2); }
        h.push(a);
    }
    for _ in 0..4 {
        for expected in [1,3,2,4] {
            let p = g.try_admit(t,&h).unwrap();
            assert_eq!(p.hint().issuer.company.as_u128(),expected);
            h.rotate_left(3);
        }
    }
    assert_eq!(g.occupancy().active,0);
    assert_eq!(denied(&g,t,&[]), Skips::default());
    let s = g.0.lock();
    assert!(s.remaining.is_empty() && s.last_app.is_empty() && s.last_urgent.is_empty());
    assert!(s.companies.is_empty() && s.jobs.is_empty() && s.consumers.is_empty());
}

#[test]
fn new_arrivals_do_not_keep_a_round_open_forever() {
    let t = Instant::now();
    let g = Admission::new(limits(1)).unwrap();
    let a = hint(t,1,1,1,Post);
    let b = hint(t,2,2,2,Post);
    assert_eq!(g.try_admit(t,&[a,b]).unwrap().hint().job.as_u128(),1);
    for (i,expected) in [2,4,1,2,7,1,2].into_iter().enumerate() {
        let n = i as u128 + 3;
        let mut incoming = hint(t,n,n,n,Post);
        incoming.issuer.tenant = Uuid::from_u128(n);
        let p = g.try_admit(t,&[incoming,b,a]).unwrap();
        assert_eq!(p.hint().job.as_u128(),expected);
    }
}

#[test]
fn due_and_id_order_with_bounded_priority() {
    let t = Instant::now();
    let later = t + Duration::from_secs(7);
    let g = Admission::new(limits(1)).unwrap();
    let batch = [hint(later,1,1,1,Post),hint(later,1,1,4,Query),
                 hint(t,1,1,3,Post),hint(t,1,1,2,Post)];
    let first = g.try_admit(t,&batch).unwrap();
    assert_eq!(first.hint().job.as_u128(),2);
    assert_eq!(first.skipped().future,2);
    drop(first);
    for expected in [4,2,4,2] {
        let p = g.try_admit(later,&batch).unwrap();
        assert_eq!(p.hint().job.as_u128(),expected);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contenders_never_overbook_and_release_notices_coalesce() {
    let g = Admission::new(limits(3)).unwrap();
    let t = Instant::now();
    let barrier = Arc::new(Barrier::new(9));
    let mut tasks = Vec::new();
    for i in 1..=8 {
        let (b,local) = (barrier.clone(),g.clone());
        tasks.push(tokio::spawn(async move {
            b.wait().await;
            local.try_admit(t,&[hint(t,i,i,i,Xsd)])
        }));
    }
    barrier.wait().await;
    let mut held = Vec::new();
    for task in tasks {
        match task.await.unwrap() {
            Ok(permit) => held.push(permit),
            Err(Error::NoCapacity(s)) => assert_eq!(s.full,1),
            _ => panic!("unexpected outcome"),
        }
    }
    assert_eq!((held.len(),g.occupancy().active),(3,3));
    let mut wake = g.subscribe();
    drop(held);
    wake.changed().await.unwrap();
    assert_eq!(g.occupancy(), Occupancy::default());
}

#[tokio::test]
async fn cancel_before_claim_refunds_local_permit() {
    let g = Admission::new(limits(1)).unwrap();
    let t = Instant::now();
    let h = hint(t,1,1,1,Token);
    let task_gate = g.clone();
    let (ready,seen) = oneshot::channel();
    let task = tokio::spawn(async move {
        let _permit = task_gate.try_admit(t,&[h]).unwrap();
        ready.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    seen.await.unwrap();
    assert_eq!(denied(&g,t,&[h]).active_job,1);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let _permit = g.try_admit(t,&[h]).unwrap();
}

#[tokio::test]
async fn abort_of_started_blocking_task_does_not_refund_live_capacity() {
    let g = Admission::new(limits(1)).unwrap();
    let t = Instant::now();
    let h = hint(t,1,1,1,Post);
    let (ready,seen) = oneshot::channel();
    let (finish,wait) = std::sync::mpsc::sync_channel(1);
    let task = g.try_admit(t,&[h]).unwrap().spawn_blocking(move |_| {
        ready.send(()).unwrap();
        wait.recv().unwrap();
    });
    seen.await.unwrap();
    task.abort();
    assert_eq!(g.occupancy().network,1);
    let drain_gate=g.clone();
    let mut changed=g.subscribe();
    let drain=tokio::spawn(async move { drain_gate.drain().await });
    changed.changed().await.unwrap();
    assert!(g.occupancy().draining);
    assert!(!drain.is_finished());
    assert!(matches!(g.try_admit(t,&[h]), Err(Error::Draining)));
    finish.send(()).unwrap();
    task.await.unwrap();
    drain.await.unwrap();
    assert_eq!(g.occupancy(),Occupancy { draining:true,..Occupancy::default() });
    assert!(matches!(g.try_admit(t,&[h]), Err(Error::Draining)));
}
