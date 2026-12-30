//! Optional passive BA-01 observer. Only built in the isolated multi-issuer LAB.
//! No dynamic labels, SQL text, command/HTTP values or fiscal payloads on the wire.
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnection, PgPoolOptions};
use std::{
    cell::RefCell, future::Future, io::Write,
    sync::{OnceLock, atomic::{AtomicU64,Ordering::Relaxed}, mpsc::{SyncSender,sync_channel}},
    time::{Instant,SystemTime,UNIX_EPOCH},
};
use uuid::Uuid;

static OUTPUT: OnceLock<SyncSender<Batch>> = OnceLock::new();
static ROOT: AtomicU64 = AtomicU64::new(0);
static LOST: AtomicU64 = AtomicU64::new(0);
static SLOT: AtomicU64 = AtomicU64::new(0);
static ORIGIN: OnceLock<Instant> = OnceLock::new();
const MAX:usize=256;
tokio::task_local! { static TASK: RefCell<Batch>; }

#[derive(Clone, Copy, Default)]
struct Stamp { mono:u64, utc:u64 }
fn clock()->Stamp {
    Stamp { mono: ORIGIN.get_or_init(Instant::now).elapsed().as_micros() as u64,
        utc: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_micros() as u64 }
}
#[derive(Clone, Copy, Default)]
struct Row {
    name:&'static str, parent:usize, start:Stamp, end:Stamp, rows:Option<u64>,
    ok:Option<bool>, tx:u32, sid:Option<u64>,
}
#[derive(Default)]
struct Batch {
    root:u64, top:usize, tx:u32, sid:Option<u64>, spans:Vec<Row>,
    seq:Option<u64>, job:Option<Uuid>, issuer:Option<Uuid>, doc:Option<Uuid>,
    owner:Option<Uuid>, phase:Option<&'static str>, lease:Option<i64>,
}
fn label(id:Uuid)->String {
    format!("{:x}",Sha256::digest(id.to_string().as_bytes()))[..16].to_owned()
}

impl Batch {
    fn new()->Self {
        Self{root:ROOT.fetch_add(1,Relaxed)+1,spans:Vec::with_capacity(24),..Self::default()}
    }
    fn start(&mut self,name:&'static str)->usize {
        if self.spans.len()>=MAX {
            LOST.fetch_add(1,Relaxed);
            return 0;
        }
        let start=clock();
        if name.starts_with("begin.") || name.starts_with("pool.") {
            self.sid=None;
            self.tx+=1;
        }
        self.spans.push(Row{name,start,parent:self.top,tx:self.tx,sid:self.sid,..Row::default()});
        self.top=self.spans.len();
        self.top
    }
    fn stop(&mut self,id:usize,count:Option<u64>,ok:Option<bool>) {
        if id==0 {return;}
        let end=clock();
        let row=&mut self.spans[id-1];
        self.top=row.parent;
        row.end=end;
        row.ok=ok;
        row.rows=count;
        if row.tx==self.tx {row.sid=self.sid;}
    }
    fn publish(self) {
        if let Some(out)=OUTPUT.get() {
            if out.try_send(self).is_err() {LOST.fetch_add(1,Relaxed);}
        }
    }
    fn write_to(&self,role:&str,run:&str,out:&mut impl Write)->std::io::Result<()> {
        let job=self.job.map(label);
        let issuer=self.issuer.map(label);
        let owner=self.owner.map(label);
        let doc=self.doc.map(label);
        for (i,r) in self.spans.iter().enumerate() {
            let data=serde_json::json!({
                "role":role,"run":run,"root":self.root,"id":i+1,"parent":r.parent,
                "name":r.name,"begin_us":r.start.mono,"end_us":r.end.mono,
                "at_us":r.start.utc,"until_us":r.end.utc,"rows":r.rows,"ok":r.ok,
                "tx":r.tx,"sid":r.sid.map(|x|format!("{x:016x}")),
                "seq":self.seq,"job":job,"issuer":issuer,"doc":doc,"phase":self.phase,
                "lease":self.lease,"owner":owner,"lost":LOST.load(Relaxed),
            });
            writeln!(out,"BA01_ACT {data}")?;
        }
        Ok(())
    }
}

pub(crate) fn start(role:&'static str)->Result<(),&'static str>{
    if std::env::var("BILLING_LAB_ACT_TRACE").as_deref()!=Ok("1") {return Ok(());}
    if !crate::access::invoice_lab::enabled() || !matches!(role,"worker"|"api")
        || std::env::var("BILLING_PROCESS").as_deref()!=Ok(role) {return Err("LAB scope required");}
    let (tx,rx)=sync_channel::<Batch>(64);
    std::thread::Builder::new().name("ba01-observer".into()).spawn(move||{
        let run=label(Uuid::new_v4());
        let mut out=std::io::stderr();
        for batch in rx {
            if batch.write_to(role,&run,&mut out).is_err(){LOST.fetch_add(1,Relaxed);}
        }
    }).map_err(|_|"LAB observer unavailable")?;
    OUTPUT.set(tx).map_err(|_|"LAB observer already running")
}

pub(crate) struct Span(usize);
pub(crate) fn enter(name:&'static str)->Span {
    Span(TASK.try_with(|t| t.borrow_mut().start(name)).unwrap_or(0))
}
impl Span {
    pub(crate) fn finish(mut self,count:Option<u64>,ok:bool){
        let _=TASK.try_with(|t|t.borrow_mut().stop(self.0,count,Some(ok)));
        self.0=0;
    }
}
impl Drop for Span {
    fn drop(&mut self){
        if self.0!=0 {let _=TASK.try_with(|t|t.borrow_mut().stop(self.0,None,None));}
    }
}
pub(crate) async fn root<T>(name:&'static str,f:impl Future<Output=T>)->T {
    if OUTPUT.get().is_none() {return f.await;}
    TASK.scope(RefCell::new(Batch::new()),async move{
        let s=enter(name);
        let v=f.await;
        drop(s);
        TASK.with(|t|t.take().publish());
        v
    }).await
}

pub(crate) fn point(name:&'static str) {
    if OUTPUT.get().is_none(){return;}
    if TASK.try_with(|_|()).is_ok(){drop(enter(name));}
    else {
        let mut b=Batch::new();
        let i=b.start(name);
        b.stop(i,None,None);
        b.publish();
    }
}
pub(crate) fn offer(owner:Uuid,issuer:Uuid){
    let _=TASK.try_with(|t|{
        let mut b=t.borrow_mut();
        b.owner=Some(owner);b.issuer=Some(issuer);b.seq=Some(SLOT.fetch_add(1,Relaxed)+1);
    });
    point("offer");
}
pub(crate) fn identify(doc:Uuid,issuer:Uuid,job:Option<Uuid>) {
    let _=TASK.try_with(|t|{
        let mut b=t.borrow_mut();b.doc=Some(doc);b.issuer=Some(issuer);b.job=job;
    });
}
pub(crate) fn claimed(doc:Uuid,issuer:Uuid,job:Uuid,lease:i64,phase:&str){
    identify(doc,issuer,Some(job));
    let _=TASK.try_with(|t|{
        let mut b=t.borrow_mut();
        b.lease=Some(lease);
        b.phase=Some(match phase{
            "TOKEN"=>"TOKEN","VALIDATE"=>"VALIDATE","POST"=>"POST","QUERY"=>"QUERY",_=>"other"
        });
    });
    point("claimed");
}

// Task locals do not propagate to spawn_blocking. Carry two timestamps
// through a bounded cell instead of making the background task log.
#[derive(Clone)]
pub(crate) struct Blocking(Option<std::sync::Arc<OnceLock<Stamp>>>);
impl Blocking {
    pub(crate) fn new()->Self {
        Self(TASK.try_with(|_|std::sync::Arc::new(OnceLock::new())).ok())
    }
    pub(crate) fn arrived(&self) {
        if let Some(c)=&self.0 {let _=c.set(clock());}
    }
    pub(crate) fn began(&self,span:Span,name:&'static str) {
        let _=TASK.try_with(|t|{
            let mut b=t.borrow_mut();
            if let Some(at)=self.0.as_ref().and_then(|v|v.get()).copied() {
                if span.0==0 {return;}
                let i=b.start(name);
                if i==0 {return;}
                b.stop(i,None,None);
                b.spans[i-1].start=b.spans[span.0-1].start;
                b.spans[i-1].end=at;
            }
        });
        drop(span);
    }
}

// SQLx 0.8 does not expose the backend PID. One scalar RTT on a traced
// checkout identifies it independent of application queries or credentials.
async fn session(db:&mut PgConnection){
    if TASK.try_with(|_|()).is_err(){return;}
    let s=enter("probe.backend");
    let id=sqlx::query_scalar::<_,String>(
        "SELECT left(encode(sha256(convert_to(concat(pid,'/',backend_start),'UTF8')),'hex'),16)
         FROM pg_stat_activity WHERE pid=pg_backend_pid()"
    ).fetch_one(db).await.ok().and_then(|s|u64::from_str_radix(&s,16).ok());
    TASK.with(|t|{
        let mut b=t.borrow_mut();
        b.sid=id;
        if id.is_none(){LOST.fetch_add(1,Relaxed);}
    });
    s.finish(Some(u64::from(id.is_some())),id.is_some());
}
pub(crate) fn observer(pool:PgPoolOptions)->PgPoolOptions{
    if OUTPUT.get().is_none(){return pool;}
    pool.after_connect(|db,_|Box::pin(async move {session(db).await;Ok(())}))
        .before_acquire(|db,_|Box::pin(async move {session(db).await;Ok(true)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_intervals_and_only_public_diagnostics(){
        let mut b=Batch::new();
        let a=b.start("root");let n=b.start("begin.claim");
        b.sid=Some(1);
        b.stop(n,Some(2),Some(true));b.stop(a,None,None);
        b.job=Some(Uuid::nil());
        let mut buf=vec![];
        b.write_to("worker","control",&mut buf).unwrap();
        let text=String::from_utf8(buf).unwrap();
        assert!(!text.contains(&Uuid::nil().to_string()));
        assert_eq!(text.lines().count(),2);
        let row:serde_json::Value=serde_json::from_str(text.lines().nth(1).unwrap()
            .strip_prefix("BA01_ACT ").unwrap()).unwrap();
        assert_eq!(row["tx"],1);assert_eq!(row["sid"],"0000000000000001");
        assert_eq!(row["parent"],1);assert_eq!(row["rows"],2);
        assert!(row["end_us"].as_u64()>=row["begin_us"].as_u64());
    }
    #[tokio::test]
    async fn unselected_has_no_sink(){
        assert!(OUTPUT.get().is_none());
        assert_eq!(root("test",async{enter("disabled").0}).await,0);
    }
}
