//! Optional, private TLS simulator only. Admission is local; the authority for
//! lease version, issuer, actor, cap and ordering remains in PostgreSQL.
use super::*;
use crate::admission::{Admission,Error,Hint,Issuer,Limits,Permit,Resource,RESOURCES};
use tokio::{sync::{oneshot,watch},task::JoinSet};

pub(super) const CAP:i64=2;
const CHARGE:usize=32*1024*1024;
const SCOPE:&str="BILLING_LAB_ADMISSION";
const SELECT:&str=concat!(include_str!("live.sql"),"\n",include_str!("cohort.sql"),
    "\n",include_str!("rank.sql"));
pub(super) const CLAIM:&str=concat!(include_str!("../claim.sql"),"\n",include_str!("../eligible.sql"),
    "\n",include_str!("cohort.sql"),"\n",include_str!("live_claim.sql"),"\n",include_str!("../reserve.sql"));

fn option(flag:Option<&str>,allowed:bool)->Result<bool>{
    match flag {
        None=>Ok(false),
        Some("2") if allowed=>Ok(true),
        _=>Err(blocked()),
    }
}

// A local cap can only restrict a previously enabled multi-issuer process.
// Never bind it to the SQL capacity checks shared with other replicas.
fn profile(flag:Option<&str>,local:Option<&str>,allowed:bool)->Result<Option<usize>>{
    match (option(flag,allowed)?,local){
        (false,None)=>Ok(None),
        (true,None)=>Ok(Some(CAP as usize)),
        (true,Some("1"))=>Ok(Some(1)),
        _=>Err(blocked()),
    }
}

fn configured_slots()->Result<Option<usize>>{
    let read=|key:&str|env::var_os(key).map(|v|v.into_string().map_err(|_|blocked())).transpose();
    let flag=read(SCOPE)?;
    let local=read("BILLING_LAB_LOCAL_SLOTS")?;
    let allowed=flag.is_some() && scoped::active() && scoped::enabled() && wake::configured()?;
    profile(flag.as_deref(),local.as_deref(),allowed)
}

pub(super) fn configured()->Result<bool>{
    Ok(configured_slots()?.is_some())
}

fn capacity(n:usize)->Result<Admission>{
    if !(1..=CAP as usize).contains(&n){return Err(blocked());}
    // One charge per *whole* phase, including verification and publication.
    // The bounded queue stays in SQL. No token, XML or key enters a hint.
    Admission::new(Limits{slots:n,company:1,application:n,network:n,resources:[n;RESOURCES],
        bytes:n*CHARGE,query_reserve:0,closing_reserve:0,batch:1}).map_err(|_|blocked())
}

fn resource(phase:&str)->Result<Resource>{
    match phase {
        "TOKEN"=>Ok(Resource::Token),
        "VALIDATE"|"QUERY"=>Ok(Resource::Query),
        "POST"=>Ok(Resource::Post),
        _=>Err(blocked()),
    }
}

// Observe shutdown *after* the last asynchronous decision. From the
// successful return to initiating COMMIT there must be no further await.
pub(super) async fn stop_reason<T:PartialEq>(expected:&T,
    decision:impl std::future::Future<Output=Result<Option<T>>>,control:&Control,
)->Result<Option<&'static str>>{
    let Some(current)=decision.await? else {return Ok(Some("deferred_authority"));};
    if &current!=expected{return Err(blocked());}
    Ok(control.stopping().then_some("shutdown"))
}

// Only a confirmed rollback returns the local slot without supervisor error.
// No signal is sent. The coordinator follows its bounded exclusion path.
pub(super) async fn discard(
    rollback:impl std::future::Future<Output=sqlx::Result<()>>,
)->Result<bool>{
    rollback.await?;
    Ok(false)
}

type Tx=Transaction<'static,Postgres>;
pub(super) struct Selection{
    tx:Option<Tx>,
    pub(super) permit:Permit,
    pub(super) version:i64,
    pub(super) phase:String,
    signal:Option<oneshot::Sender<()>>,
}
impl Selection{
    pub(super) fn take_transaction(&mut self)->Result<Tx>{
        self.tx.take().ok_or_else(blocked)
    }
    pub(super) fn check(&self,j:&Job)->Result<()>{
        let h=self.permit.hint();
        if j.id!=h.job || j.phase!=self.phase || j.doc.tenant!=h.issuer.tenant
            || j.doc.target.company!=h.issuer.company || self.version.checked_add(1)!=Some(j.version)
            || h.resource!=resource(&j.phase)? || !configured()? {return Err(blocked());}
        Ok(())
    }
    pub(super) fn admitted(&mut self){
        if let Some(tx)=self.signal.take(){let _=tx.send(());}
    }
}

enum Plan{
    Busy,
    Defer(Uuid),
    Wait(Option<i64>),
    Ready(Selection),
}

async fn plan(pool:&PgPool,company:Uuid,skip:&[Uuid],gate:&Admission)->Result<Plan>{
    if !permitted(company) || !configured()? {return Err(blocked());}
    let mut tx=pool.begin().await?;
    // Share 08's xact lock with serial consumers. All waits for capacity
    // happen *outside* SQL. The reverse lock order uses try-locks only.
    if !scoped::slot(&mut tx).await? {
        tx.rollback().await?;
        return Ok(Plan::Busy);
    }
    let Some(row)=sqlx::query(SELECT).bind(company).bind(skip).bind(CAP)
        .fetch_optional(&mut *tx).await? else {
        tx.rollback().await?;
        return Ok(Plan::Wait(None));
    };
    let delay:i64=row.try_get("wake_ms")?;
    if delay>0 {
        tx.rollback().await?;
        return Ok(Plan::Wait(Some(delay)));
    }
    let target:Uuid=row.try_get("company_id")?;
    let phase:String=row.try_get("phase")?;
    let now=std::time::Instant::now();
    let hint=Hint{issuer:Issuer{tenant:row.try_get("tenant_id")?,company:target},
        application:row.try_get("app")?,job:row.try_get("id")?,resource:resource(&phase)?,
        due:now,bytes:CHARGE};
    let permit=match gate.try_admit(now,&[hint]){
        Ok(p)=>p,
        Err(Error::NoCapacity(_))=>{
            tx.rollback().await?;
            return Ok(Plan::Defer(target));
        }
        Err(_)=>return Err(blocked()),
    };
    let acquired:bool=sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,7))")
        .bind(target.to_string()).fetch_one(&mut *tx).await?;
    if !acquired {
        tx.rollback().await?;
        return Ok(Plan::Defer(target));
    }
    Ok(Plan::Ready(Selection{tx:Some(tx),permit,phase,version:row.try_get("lease_version")?,signal:None}))
}

type Tasks=JoinSet<Result<bool>>;
fn full(tasks:&Tasks,local:usize)->bool{tasks.len()>=local}
fn complete(done:std::result::Result<Result<bool>,tokio::task::JoinError>,control:&Control)->bool{
    match done {
        Ok(Ok(_))=>true,
        _=>{control.unavailable();eprintln!("worker: scoped phase unavailable");false}
    }
}

fn postpone(deferred:&mut Vec<Uuid>,retry:&mut Instant,issuer:Uuid,now:Instant){
    if deferred.is_empty(){*retry=now+Duration::from_millis(250);}
    deferred.push(issuer);
}

async fn run(pool:&PgPool,provider:&WorkerProvider,owner:Uuid,company:Uuid,control:&mut Control,
    health:&str,notices:&mut watch::Receiver<()>,gate:&Admission,tasks:&mut Tasks,local:usize)->Result<()>{
    let instance=Uuid::new_v4().to_string();
    let mut pulse_at=Instant::now();
    let mut deferred=Vec::<Uuid>::new();
    let mut retry=Instant::now();
    loop {
        if control.stopping(){return Ok(());}
        // Bound both running futures and completed-but-not-yet-reaped tasks.
        while let Some(result)=tasks.try_join_next(){
            if !complete(result,control){return Err(blocked());}
        }
        if full(tasks,local) {
            tokio::select!{
                biased;
                _=control.stopped()=>return Ok(()),
                Some(result)=tasks.join_next()=>if !complete(result,control){return Err(blocked());},
            }
            continue;
        }
        if Instant::now()>=retry {deferred.clear();}
        notices.borrow_and_update();
        let start=Instant::now();
        let candidate=plan(pool,company,&deferred,gate).await?;
        if control.stopping(){return Ok(());}
        let lost=match candidate {
            Plan::Busy=>{
                tokio::select!{
                    _=control.stopped()=>return Ok(()),
                    _=sleep(Duration::from_millis(75+rand::random::<u64>()%50))=>(),
                }
                continue;
            }
            Plan::Defer(issuer)=>issuer,
            Plan::Ready(mut choice)=>{
                let issuer=choice.permit.hint().issuer.company;
                let (tx,rx)=oneshot::channel();
                choice.signal=Some(tx);
                let db=pool.clone();
                let mut child=control.clone();
                let shared=provider.clone();
                tasks.spawn(async move {
                    crate::activation::root("worker.step",
                        tick_inner(&db,&shared,owner,issuer,&mut child,Some(choice))).await
                });
                // Release the selector only after commit. On shutdown this
                // task still owns the permit and the normal finish fence.
                if rx.await.is_ok(){
                    wake::pulse(pool,health,&instance,&mut pulse_at,control).await;
                    continue;
                }
                issuer
            }
            Plan::Wait(ms)=>{
                observation::wait(owner,ms,start.elapsed());
                let mut until=start+ms.map(|v|Duration::from_millis(v.clamp(1,8000) as u64))
                    .unwrap_or(Duration::from_secs(10));
                if !deferred.is_empty(){until=until.min(retry);}
                loop{
                    tokio::select!{
                        biased;
                        _=control.stopped()=>return Ok(()),
                        Some(result)=tasks.join_next(),if !tasks.is_empty()=>{
                            if !complete(result,control){return Err(blocked());}
                            break;
                        },
                        next=wake::wait_for_work(notices,until,pulse_at)=>if next?{break;},
                    }
                    if tokio::time::timeout_at(until,
                        wake::pulse(pool,health,&instance,&mut pulse_at,control)).await.is_err(){break;}
                }
                continue;
            }
        };
        // A missed SKIP LOCKED row, busy issuer, or local-only transition
        // does not buy a turn or prevent another issuer taking the slot.
        postpone(&mut deferred,&mut retry,lost,Instant::now());
        if deferred.len()>=64 {tokio::time::sleep_until(retry).await;}
    }
}

pub(super) async fn drive(pool:&PgPool,provider:&WorkerProvider,owner:Uuid,company:Uuid,
    control:&mut Control,health:&str,notices:&mut watch::Receiver<()>)->Result<()>{
    let local=configured_slots()?.ok_or_else(blocked)?;
    let gate=capacity(local)?;
    let mut tasks=Tasks::new();
    if local==1 {
        eprintln!("billing: scoped LAB admission active (2 global, 1 per issuer, 1 local)");
    } else {
        eprintln!("billing: scoped LAB admission active (2 global, 1 per issuer)");
    }
    let mut result=run(pool,provider,owner,company,control,health,notices,&gate,&mut tasks,local).await;
    gate.close();
    if result.is_err(){control.unavailable();}
    while let Some(done)=tasks.join_next().await {
        if !complete(done,control){result=Err(blocked());}
    }
    gate.drain().await;
    result
}

#[cfg(test)]
mod tests{
    use super::*;

    #[test]
    fn local_restriction_requires_an_enabled_worker(){
        assert!(matches!(profile(None,None,true),Ok(None)));
        assert!(matches!(profile(Some("2"),None,true),Ok(Some(2))));
        assert!(matches!(profile(Some("2"),Some("1"),true),Ok(Some(1))));
        assert!(profile(None,Some("1"),true).is_err());
        assert!(profile(Some("1"),Some("1"),true).is_err());
        assert!(profile(Some("2"),Some("1"),false).is_err());
        for flag in ["","0","01","1 ","2","3","true"]{
            assert!(profile(Some("2"),Some(flag),true).is_err());
        }
        assert!(capacity(0).is_err() && capacity(3).is_err());
        assert_eq!(CAP,2);
        assert!(SELECT.contains("count(*) >= $3"));
        assert!(CLAIM.contains("active.lease_until>statement_timestamp()) < $8"));
    }

    #[tokio::test]
    async fn one_local_permit_and_one_task_until_reaped(){
        let local=profile(Some("2"),Some("1"),true).ok().flatten().unwrap();
        let gate=capacity(local).ok().unwrap();
        let (mut selected,rx)=held(&gate,1);
        let mut tasks=Tasks::new();
        let (release,wait)=oneshot::channel();
        let (returned,free)=oneshot::channel();
        tasks.spawn(async move{
            selected.admitted();
            wait.await.unwrap();
            drop(selected);
            returned.send(()).unwrap();
            Ok(true)
        });
        rx.await.unwrap();
        assert!(full(&tasks,local));
        let other=hint(2,22);
        assert!(matches!(gate.try_admit(other.due,&[other]),Err(Error::NoCapacity(_))));
        assert_eq!(gate.occupancy().bytes,CHARGE);
        release.send(()).unwrap();
        free.await.unwrap();
        assert_eq!(gate.occupancy().active,0);
        assert!(full(&tasks,local));
        assert!(!full(&tasks,CAP as usize));
        assert!(matches!(tasks.join_next().await,Some(Ok(Ok(true)))));
        assert!(!full(&tasks,local));
        let (_next,_rx)=held(&gate,2);
        assert_eq!(gate.occupancy().active,1);
    }

    #[test]
    fn fail_closed_or_original_serial(){
        assert!(matches!(option(None,true),Ok(false)));
        assert!(matches!(option(None,false),Ok(false)));
        assert!(matches!(option(Some("2"),true),Ok(true)));
        for flag in ["","0","1","2 ","3","4","true"]{
            assert!(option(Some(flag),true).is_err());
        }
        assert!(option(Some("2"),false).is_err());
        assert!(resource("PREPARE_MR").is_err());
        assert!(resource("UNKNOWN").is_err());
        for phase in ["TOKEN","POST","VALIDATE","QUERY"]{assert!(resource(phase).is_ok());}
    }

    fn held(gate:&Admission,who:u128)->(Selection,oneshot::Receiver<()>){
        let h=hint(who,who+100);
        let (tx,rx)=oneshot::channel();
        let s=Selection{tx:None,permit:gate.try_admit(h.due,&[h]).unwrap(),phase:"QUERY".into(),
            version:1,signal:Some(tx)};
        (s,rx)
    }

    #[tokio::test]
    async fn late_stop_rolls_back_and_postcommit_stop_drains_once(){
        // Both interleavings use the real pre-commit decision, the same
        // shared control as the supervisor, and the coordinator's channel.
        for early in [true,false] {
            let gate=capacity(CAP as usize).ok().unwrap();
            let (halt,control)=Control::unmanaged();
            let (mut choice,admitted)=held(&gate,1);
            let (entered,inside)=oneshot::channel();
            let (resume,wait)=oneshot::channel();
            let (finish,dispatch)=oneshot::channel();
            let observed=std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let events=observed.clone();
            let handle=tokio::spawn(async move{
                let reason=stop_reason(&17u64,async move{
                    entered.send(()).unwrap();
                    wait.await.unwrap();
                    Ok(Some(17))
                },&control).await.ok().unwrap();
                if let Some(reason)=reason{
                    assert_eq!(reason,"shutdown");
                    assert!(matches!(discard(async{
                        events.lock().unwrap().push("rollback");
                        Ok(())
                    }).await,Ok(false)));
                    drop(choice);
                    return;
                }
                // Model one acknowledged reservation followed by an
                // in-flight operation, not a second admission.
                events.lock().unwrap().push("commit");
                choice.admitted();
                events.lock().unwrap().push("dispatch");
                dispatch.await.unwrap();
                assert!(control.stopping());
                events.lock().unwrap().push("finish");
                drop(choice);
            });
            inside.await.unwrap();
            assert_eq!(gate.occupancy().active,1);
            if early{halt.send_replace(true);}
            resume.send(()).unwrap();
            if early{
                assert!(admitted.await.is_err());
                handle.await.unwrap();
                assert_eq!(*observed.lock().unwrap(),vec!["rollback"]);
            }else{
                admitted.await.unwrap();
                halt.send_replace(true);
                gate.close();
                assert_eq!(gate.occupancy().active,1);
                finish.send(()).unwrap();
                handle.await.unwrap();
                assert_eq!(*observed.lock().unwrap(),vec!["commit","dispatch","finish"]);
            }
            gate.drain().await;
            assert_eq!(gate.occupancy().active,0);
        }
    }

    #[tokio::test]
    async fn local_denial_does_not_restart_a_healthy_replica(){
        let (_,control)=Control::unmanaged();
        let gate=capacity(CAP as usize).ok().unwrap();
        let now=Instant::now();
        let mut retry=now;
        let mut deferred=Vec::new();
        for a in [1u128,2,3] {
            let (s,rx)=held(&gate,a);
            let reason=stop_reason(&9,async{Ok(None)},&control).await.ok().unwrap();
            assert_eq!(reason,Some("deferred_authority"));
            let task=tokio::spawn(async move{
                let outcome=discard(async{Ok(())}).await;
                drop(s);
                outcome
            });
            assert!(rx.await.is_err());
            assert!(complete(task.await,&control));
            postpone(&mut deferred,&mut retry,Uuid::from_u128(a),now);
            assert_eq!(gate.occupancy().active,0);
            assert_eq!(gate.occupancy().bytes,0);
        }
        assert_eq!(deferred.len(),3);
        assert_eq!(retry-now,Duration::from_millis(250));
        for b in [4,5]{
            let (mut s,rx)=held(&gate,b);
            assert!(!deferred.contains(&s.permit.hint().issuer.company));
            s.admitted();
            assert!(rx.await.is_ok());
        }
        // The next round can use the original issuer without a restart.
        let (mut s,rx)=held(&gate,1);
        assert!(matches!(stop_reason(&9,async{Ok(Some(9))},&control).await,Ok(None)));
        s.admitted();
        assert!(rx.await.is_ok());
        assert!(matches!(stop_reason(&9,async{Ok(Some(8))},&control).await,Err(_)));
        assert!(matches!(stop_reason(&9,async{Err(blocked())},&control).await,Err(_)));
        let failed=tokio::spawn(discard(async{Err(sqlx::Error::PoolClosed)}));
        assert!(!complete(failed.await,&control));
    }

    #[test]
    fn shared_fences_and_exact_hints(){
        assert!(CLAIM.contains(include_str!("cohort.sql")));
        assert!(SELECT.contains(include_str!("cohort.sql")));
        assert!(CLAIM.contains(include_str!("../eligible.sql")));
        assert!(CLAIM.contains(include_str!("../reserve.sql")));
        for condition in ["j.id=$4","j.lease_version=$5","j.phase=$6","origin_consumer_id=$7",
            "slots.occupied=0","active.lease_until>statement_timestamp()) < $8"]{
            assert!(CLAIM.contains(condition));
        }
    }

    fn hint(company:u128, job:u128)->Hint{
        Hint{issuer:Issuer{tenant:Uuid::from_u128(42),company:Uuid::from_u128(company)},
            job:Uuid::from_u128(job),application:Uuid::from_u128(123),
            resource:Resource::Query,due:std::time::Instant::now(),bytes:CHARGE}
    }

    #[tokio::test]
    async fn reservation_signal_does_not_return_a_slot(){
        let gate=capacity(CAP as usize).ok().unwrap();
        let take=|h:Hint|gate.try_admit(h.due,&[h]);
        let (tx,rx)=oneshot::channel();
        let mut choice=Selection{tx:None,permit:take(hint(1,11)).unwrap(),version:1,
            phase:"QUERY".into(),signal:Some(tx)};
        assert!(choice.take_transaction().is_err());
        choice.admitted();
        assert!(rx.await.is_ok());
        assert!(take(hint(1,12)).is_err());
        let second=take(hint(2,21)).unwrap();
        assert!(take(hint(3,31)).is_err());
        assert_eq!(gate.occupancy().active,2);
        drop(choice);
        let third=take(hint(3,31)).unwrap();
        assert_eq!(gate.occupancy().bytes,CHARGE*2);
        gate.close();
        drop(second);
        assert!(take(hint(2,21)).is_err());
        drop(third);
        gate.drain().await;
        assert_eq!(gate.occupancy().bytes,0);
    }
}
