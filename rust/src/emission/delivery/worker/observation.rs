//! Passive instrumentation for the isolated BA-01 lab worker only.
//! No SQL, control channel, filesystem, retry, or externally supplied text.
use super::*;
use sha2::{Digest,Sha256};
use std::{
    io::{Write,stderr},
    sync::atomic::{AtomicU64,Ordering::Relaxed},
    time::{SystemTime,UNIX_EPOCH},
};
static COUNTER:AtomicU64=AtomicU64::new(0);
static ORIGIN:std::sync::OnceLock<std::time::Instant>=std::sync::OnceLock::new();
fn monotonic_us()->u64 {
    ORIGIN.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}
static COST_NS:AtomicU64=AtomicU64::new(0);
static WRITE_ERRORS:AtomicU64=AtomicU64::new(0);

fn enabled()->bool {
    env::var("BILLING_LAB_SLOT_TRACE").as_deref()==Ok("1")
        && env::var("BILLING_PROCESS").as_deref()==Ok("worker")
        && access::invoice_lab::enabled() && route()==Some("SIMULATOR_TLS")
}

fn short(value:&str,n:usize)->String {
    format!("{:x}",Sha256::digest(value.as_bytes()))[..n].to_owned()
}
fn label(id:Uuid)->String { short(&id.to_string(),16) }
fn phase(value:&str)->&'static str {
    match value {
        "TOKEN"=>"TOKEN","VALIDATE"=>"VALIDATE","POST"=>"POST","QUERY"=>"QUERY",_=>"other",
    }
}

#[derive(Clone,Copy,PartialEq)]
enum State { Open, Committing, Reserved, Closed }
impl State {
    fn interrupted(self)->Option<&'static str> {
        match self {
            Self::Open=>Some("lost"), Self::Committing=>Some("commit_unknown"),
            Self::Reserved=>Some("pending"), Self::Closed=>None,
        }
    }
}

pub(super) struct Slot {
    state:State,
    reason:&'static str,
    fields:Option<Value>,
}
impl Slot {
    pub(super) fn offer(owner:Uuid,company:Uuid)->Self {
        let mut s=Self{state:State::Closed,reason:"admission",fields:None};
        if enabled() {
            let start=std::time::Instant::now();
            let seq=COUNTER.fetch_add(1,Relaxed)+1;
            s.fields=Some(json!({
                "run":label(owner),"seq":seq,"issuer":label(company),
                "job":null,"phase":null,"lease":null,"ref":null,"quota":1,"eligible":true
            }));
            s.state=State::Open;
            s.write("offer","due",start);
        }
        s
    }

    fn write(&mut self,event:&'static str,reason:&'static str,start:std::time::Instant) {
        if let Some(fields)=self.fields.as_mut() {
            fields["event"]=json!(event);
            fields["reason"]=json!(reason);
            fields["mono_us"]=json!(monotonic_us());
            fields["at_us"]=json!(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_micros() as u64);
            fields["observer_ns"]=json!(COST_NS.load(Relaxed));
            fields["write_errors"]=json!(WRITE_ERRORS.load(Relaxed));
            let line=format!("BA01_SLOT {fields}\n");
            if stderr().lock().write_all(line.as_bytes()).is_err() {
                WRITE_ERRORS.fetch_add(1,Relaxed);
            }
            COST_NS.fetch_add(start.elapsed().as_nanos() as u64,Relaxed);
        }
    }

    pub(super) fn claim(&mut self,j:&Job) {
        let Some(fields)=self.fields.as_mut() else {return;};
        let start=std::time::Instant::now();
        fields["job"]=json!(label(j.id));
        fields["phase"]=json!(phase(&j.phase));
        fields["lease"]=json!(j.version);
        fields["ref"]=json!(short(&j.clave,12));
        self.reason="local_check";
        self.write("claim","provisional",start);
    }
    pub(super) fn reason(&mut self,reason:&'static str) { self.reason=reason; }
    pub(super) fn committing(&mut self) {
        if self.fields.is_some() {
            self.reason="check_journal";
            self.state=State::Committing;
        }
    }
    pub(super) fn reserved(&mut self) {
        if self.state==State::Committing {
            self.state=State::Reserved;
            self.write("reserved","committed",std::time::Instant::now());
        }
    }
    pub(super) fn finished(&mut self,code:&'static str) {
        if self.state==State::Reserved {
            self.state=State::Closed;
            self.write("finished",code,std::time::Instant::now());
        }
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(event)=self.state.interrupted() {
            self.write(event,self.reason,std::time::Instant::now());
        }
    }
}

pub(super) fn wait(owner:Uuid,ms:Option<i64>,selector:Duration) {
    if !enabled() {return;}
    let start=std::time::Instant::now();
    let reason=if ms.is_some() {"scheduled_or_busy"} else {"idle"};
    let mut s=Slot{state:State::Closed,reason,fields:Some(json!({
        "run":label(owner),"seq":null,"eligible":false,"wait_ms":ms,
        "selector_us":selector.as_micros() as u64
    }))};
    s.write("wait",reason,start);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_slot_or_telemetry_without_activation() {
        assert!(!enabled());
        let before=COUNTER.load(Relaxed);
        let mut s=Slot::offer(Uuid::nil(),Uuid::nil());
        s.committing();
        s.reserved();
        assert!(s.fields.is_none() && s.state==State::Closed);
        assert_eq!(before,COUNTER.load(Relaxed));
    }

    #[test]
    fn provisional_and_uncertain_never_count_as_durable() {
        assert_eq!(State::Open.interrupted(),Some("lost"));
        assert_eq!(State::Committing.interrupted(),Some("commit_unknown"));
        assert_eq!(State::Reserved.interrupted(),Some("pending"));
        assert_eq!(State::Closed.interrupted(),None);
    }

    #[test]
    fn bounded_correlators_and_fixed_vocabulary() {
        let first=monotonic_us();
        assert!(monotonic_us()>=first);
        assert_eq!(label(Uuid::nil()),"12b9377cbe7e5c94");
        assert_eq!(short("abc",12),"ba7816bf8f01");
        assert_eq!(phase("other\ninput"),"other");
        assert_eq!(phase("POST"),"POST");
    }
}
