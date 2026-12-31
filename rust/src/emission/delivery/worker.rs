use super::provider::Provider;
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sqlx::{Postgres, Transaction, postgres::PgRow};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

#[cfg(not(feature = "lab"))]
mod preflight;
#[cfg(not(feature = "lab"))]
pub use preflight::preflight_read_only;

use crate::runtime::Control;

#[cfg(feature="lab-multi")]
type WorkerProvider=std::sync::Arc<Provider>;
#[cfg(not(feature="lab-multi"))]
type WorkerProvider=Provider;

pub(crate) struct Processor {
    provider: WorkerProvider,
    company: Uuid,
}

impl Processor {
    pub(crate) fn new() -> Result<Self> {
        let provider = Provider::new()?;
        let company = env::var("BILLING_STAG_ALLOWED_COMPANY_ID").map_err(|_| blocked())?;
        let company = uuid(&company)?;
        if !permitted(company) {
            return Err(blocked());
        }
        wake::configured()?;
        #[cfg(feature="lab-multi")]
        live::configured()?;
        #[cfg(not(feature="lab-multi"))]
        if env::var_os("BILLING_LAB_ADMISSION").is_some() {return Err(blocked());}
        Ok(Self { provider:provider.into(), company })
    }

    pub(crate) async fn drive(&self, pool: &PgPool, mut control: Control) -> Result<()> {
        wake::run(pool, &self.provider, Uuid::new_v4(), self.company, &mut control).await
    }
}

pub async fn run(pool: PgPool) -> Result<()> {
    let (_lifetime, control) = Control::unmanaged();
    Processor::new()?.drive(&pool, control).await
}

mod wake;
#[cfg(all(feature="lab",feature="lab-multi"))]
mod scoped;
#[cfg(all(feature="lab",feature="lab-multi"))]
mod live;
#[cfg(all(feature="lab",feature="lab-multi"))]
mod observation;

// A legacy request always keeps its original company authorization. A
// scoped LAB request owns a fresh, locked decision until the last fence.
enum PhaseDb {
    Standard(sqlx::pool::PoolConnection<Postgres>),
    #[cfg(all(feature="lab",feature="lab-multi"))]
    Scope(Transaction<'static,Postgres>, scoped::Approval),
}


// Both queries use the same visibility and capacity predicates. Only the
// claim locks rows, always after the issuer's admission lock.
const CLAIM: &str = concat!(
    include_str!("claim.sql"), "\n",
    include_str!("eligible.sql"), "\n",
    include_str!("reserve.sql"),
);
const DEADLINE: &str = concat!(include_str!("deadline.sql"), "\n", include_str!("eligible.sql"));

pub(super) struct Job {
    pub id: Uuid,
    pub version: i64,
    pub correlation: Uuid,
    pub phase: String,
    pub continuation: String,
    pub doc: Document,
    pub clave: String,
    pub sequence: String,
    pub token: i64,
    pub repeated_unauthorized: bool,
    actor: Uuid,
    owner: Uuid,
    policy: Value,
    attempt: i32,
    posts: i32,
    grants: i32,
    review_limits: Value,
    acknowledged: bool,
    uncertain: bool,
    signed: Option<String>,
}

pub(super) struct Outcome {
    next: String,
    pub(super) code: &'static str,
    pub http: Option<i32>,
    pub delay: i64,
    pub location: Option<String>,
    pub xml: Option<String>,
    pub authority: Option<(String,bool,String)>,
    pub response_digest: Option<String>,
    before_write: bool,
}
impl Outcome {
    pub fn next(next: &str, code: &'static str) -> Self {
        Self {
            next: next.into(),
            code,
            http: None,
            delay: 0,
            location: None,
            xml: None,
            authority: None,
            response_digest: None,
            before_write: false,
        }
    }
    // Opt in only for failures known to precede every possible socket write.
    pub fn unsent(mut self) -> Self {
        self.before_write = true;
        self
    }
    pub fn review(code: &'static str) -> Self {
        Self::next("", code)
    }
}

impl Job {
    fn from(r: PgRow, owner: Uuid) -> Result<Self> {
        Ok(Self {
            id: r.try_get("id")?,
            version: r.try_get::<i64, _>("lease_version")? + 1,
            correlation: r.try_get("correlation_id")?,
            phase: r.try_get("phase")?,
            continuation: r.try_get("continuation")?,
            repeated_unauthorized: r.try_get("repeated_unauthorized")?,
            actor: r.try_get("actor_id")?,
            owner,
            doc: Document {
                id: r.try_get("document_id")?,
                tenant: r.try_get("tenant_id")?,
                target: Target {
                    company: r.try_get("company_id")?,
                    environment: Environment::Sandbox,
                },
                kind: kind(r.try_get("kind")?)?,
            },
            clave: r.try_get("clave")?,
            sequence: r.try_get("sequence")?,
            policy: match r.try_get::<Option<Value>, _>("policy")? {
                Some(p) => {
                    validate_policy(&p)?;
                    p
                }
                None if r.try_get::<Option<Uuid>, _>("legacy_job")?.is_none() => policy()?,
                None => return Err(blocked()),
            },
            attempt: r.try_get("phase_attempt")?,
            posts: r.try_get("post_count")?,
            grants: r.try_get("review_grants")?,
            review_limits: r.try_get("review_limits")?,
            acknowledged: r.try_get("acknowledged")?,
            uncertain: r.try_get("uncertain")?,
            token: r.try_get("token_version")?,
            signed: r.try_get("signed_digest")?,
        })
    }
    pub fn mr(&self) -> bool {
        self.signed.is_none()
    }
    pub fn single(&self) -> bool {
        self.policy["single"] != false || single()
    }
    fn backoff(&self) -> i64 {
        let cap = self.policy["CAP_MS"].as_i64().unwrap_or(60000);
        let base = self.policy["DELAY_MS"].as_i64().unwrap_or(1000);
        let wait = (base << ((self.attempt - 1).clamp(0, 16))).min(cap);
        wait + rand::random::<i64>()
            .rem_euclid((wait / 2).max(1))
            .min(cap - wait)
    }
    pub fn connection_failed(&self) -> Outcome {
        let mut out = Outcome::next(&self.phase, "ERROR_CONNECT").unsent();
        out.delay = self.backoff();
        out
    }
    pub fn retry(&self, code: &'static str, delay: i64) -> Outcome {
        if self.phase == "POST" && self.single() {
            return self.unknown(code, delay);
        }
        let mut out = Outcome::next(&self.phase, code);
        out.delay = self.backoff().max(delay);
        out
    }
    pub fn unknown(&self, code: &'static str, delay: i64) -> Outcome {
        let mut out = Outcome::next("QUERY", code);
        out.delay = self.backoff().max(delay);
        out
    }
    pub fn ambiguous(&self, code: &'static str, delay: i64) -> Outcome {
        if self.phase == "POST" {
            self.unknown(code, delay)
        } else {
            self.retry(code, delay)
        }
    }
    pub fn renew(&self, code: &'static str) -> Outcome {
        let mut out = Outcome::next("TOKEN", code);
        out.delay = self.backoff();
        out
    }
    fn token_or_renew(&self, token: Option<String>) -> std::result::Result<String, Outcome> {
        token.ok_or_else(|| {
            if secure() && self.phase == "POST" {
                self.unknown("ERROR_TOKEN_MISSING", 0)
            } else {
                self.renew("ERROR_TOKEN_MISSING").unsent()
            }
        })
    }
    async fn execute(&self, pool: &PgPool, provider: &Provider) -> Result<Outcome> {
        let mut db = pool.acquire().await?;
        let key = auth::Key {
            id: self.actor,
            hash: sqlx::query_scalar("SELECT key_hash FROM api_keys WHERE id=$1")
                .bind(self.actor)
                .fetch_one(&mut *db)
                .await?,
        };
        let allowed = access::authorize(
            &mut db,
            &key,
            self.doc.target,
            if self.mr() && self.grants > 0 {
                Operation::ReconcileReceiverMessage
            } else {
                self.doc.kind.operation("")
            },
            &mut Event::new(),
        )
        .await?;
        if allowed.tenant != self.doc.tenant {
            return Err(blocked());
        }
        if self.phase == "PREPARE_MR" {
            drop(db);
            if !enabled() || !self.mr() {
                return Err(blocked());
            }
            let lease = signing::ReceiverLease {
                job: self.id, message: self.doc.id, owner: self.owner, version: self.version,
                actor: self.actor, tenant: self.doc.tenant, company: self.doc.target.company,
                sequence: &self.sequence, clave: &self.clave, attempt: self.attempt, tls: secure(),
            };
            signing::authorized_sign(pool, key, self.doc.target, self.doc.kind, self.doc.id, Some(&lease)).await?;
            return Ok(Outcome::next("TOKEN", "SIGNED"));
        }
        if !digits(&self.clave, 50) || !digits(&self.sequence, 20) {
            return Err(blocked());
        }
        let reference = credentials(&mut db, self.doc).await?;
        let signed = eligible(
            &mut db,
            self.doc,
            self.phase != "QUERY" && self.continuation != "QUERY",
        )
        .await?;
        if self.signed.as_ref().is_some_and(|s| s != &signed.digest) {
            return Err(blocked());
        }
        let raw=env::var(&reference).map_err(|_|blocked())?;
        self.execute_ready(PhaseDb::Standard(db),provider,signed,raw).await
    }

    async fn execute_ready(
        &self, mut phase_db:PhaseDb, provider:&Provider, signed:signing::Signed, raw:String,
    )->Result<Outcome> {
    lab_span!("phase.execute");
        let mut db:&mut PgConnection=match &mut phase_db {
            PhaseDb::Standard(db)=>db,
            #[cfg(all(feature="lab",feature="lab-multi"))]
            PhaseDb::Scope(tx,_)=>tx,
        };
        let mut body = Value::Null;
        let token = if self.phase == "TOKEN" {
            body = serde_json::from_str(&raw)
                .map_err(|_| blocked())?;
            String::new()
        } else {
            match self.token_or_renew(provider.token(self, &raw)) {
                Ok(token) => token,
                Err(outcome) => return Ok(outcome),
            }
        };
        if self.phase == "POST" {
            let (seller, buyer) = if self.mr() {
                let order: Value =
                    sqlx::query_scalar("SELECT order_body FROM receiver_messages WHERE id=$1")
                        .bind(self.doc.id)
                        .fetch_one(&mut *db)
                        .await?;
                let invoice = receiver::decode(&order, "invoiceXmlBase64")?;
                let accepted = receiver::decode(&order, "invoiceAcceptanceXmlBase64")?;
                if !access::invoice_xml_allowed(&invoice) || !access::invoice_xml_allowed(&accepted)
                {
                    return Err(blocked());
                }
                let row = sqlx::query(include_str!("../receiver.sql"))
                    .bind(invoice)
                    .bind(accepted)
                    .bind(self.doc.target.company)
                    .bind(self.doc.tenant)
                    .fetch_one(&mut *db)
                    .await?;
                (
                    Some(row.try_get::<String, _>("seller_type")?),
                    Some(row.try_get::<String, _>("buyer_type")?),
                )
            } else {
                (None, None)
            };
            let xml = std::str::from_utf8(&signed.bytes).map_err(|_| blocked())?;
            if !access::invoice_xml_allowed(xml) {
                return Err(blocked());
            }
            body = lab_probe!("post.wire",fetch_one, sqlx::query_scalar(include_str!("wire.sql"))
                .bind(xml)
                .bind(&self.clave)
                .bind(&self.sequence)
                .bind(seller)
                .bind(buyer)
                .bind(self.doc.target.company)
                .bind(secure())
                .fetch_one(&mut *db)
                .await)?;
            if self.doc.kind == Kind::Ticket && body["receptor"]["numeroIdentificacion"].is_null() {
                body.as_object_mut().ok_or_else(blocked)?.remove("receptor");
            }
            body["comprobanteXml"] = json!(STANDARD.encode(&signed.bytes));
            if self.mr() {
                body["consecutivoReceptor"] = json!(self.sequence)
            }
        }
        if self.phase == "POST" {
            self.doc.check_reference_age(&mut db).await?;
        }
        // A resolution of the buyer decision names both supplier and buyer.
        // Validate those identities against the verified supplier invoice.
        let supplier=if secure() && self.mr() && self.phase=="QUERY" {
            let source:Value=sqlx::query_scalar("SELECT order_body FROM receiver_messages WHERE id=$1 AND tenant_id=$2
                AND company_id=$3 AND invoice_key=$4 AND receiver_sequence=$5")
                .bind(self.doc.id).bind(self.doc.tenant).bind(self.doc.target.company).bind(&self.clave)
                .bind(&self.sequence).fetch_one(&mut *db).await?;
            Some(receiver::decode(&source,"invoiceXmlBase64")?)
        } else {None};
        // Last fence before I/O. The attempt and the lease already committed.
        let peer=route().ok_or_else(blocked)?;
        if secure() {
            permit::job(&mut db,self.id,self.doc.id,self.actor,self.mr()).await?;
        }
        let current:bool=lab_probe!("phase.cursor",fetch_one, sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM fiscal_work w JOIN fiscal_jobs j ON j.id=w.id
                JOIN fiscal_attempts a ON a.job_id=w.id
                AND a.lease_version=w.lease_version AND a.phase=w.phase AND a.owner_id=w.owner_id
                AND a.result IS NULL AND a.finished_at IS NULL
            WHERE w.id=$1 AND w.owner_id=$2 AND w.lease_version=$3 AND w.phase=$4
              AND w.lease_until>clock_timestamp() AND w.result IS NULL
              AND coalesce(j.review_until,w.created_at+make_interval(secs=>(w.policy->>'AGE')::int))>clock_timestamp()
              AND w.status NOT IN ('ACCEPTED','REJECTED','SUPERSEDED','FINISHED')
              AND (w.receiver_message_id IS NOT NULL OR w.document_status='READY_TO_SUBMIT')
              AND w.document_id=$5 AND w.company_id=$6 AND w.tenant_id=$7 AND w.environment='SANDBOX'
              AND w.actor_id=$8 AND w.clave=$9 AND w.sequence=$10 AND w.policy=$11
              AND coalesce(w.policy->>'transport','SIMULATOR_HTTP')=$12
              AND ($12='SIMULATOR_HTTP' OR EXISTS (
                SELECT FROM fiscal_tls_orders o WHERE o.job_id=w.id AND o.route=$12 AND o.company_id=w.company_id
                  AND o.tenant_id=w.tenant_id AND o.clave=w.clave AND o.signed_sha256=$13
                  AND (w.phase<>'POST' OR (o.post_reserved_at IS NOT NULL AND o.post_lease=w.lease_version
                    AND o.validated_at IS NOT NULL AND w.post_count=1 AND NOT w.acknowledged AND NOT w.uncertain))
                  AND ((o.document_id=w.document_id AND o.signed_sha256=w.signed_digest)
                    OR (o.receiver_message_id=w.receiver_message_id AND o.receiver_sequence=w.sequence)))))")
            .bind(self.id).bind(self.owner).bind(self.version).bind(&self.phase)
            .bind(self.doc.id).bind(self.doc.target.company).bind(self.doc.tenant).bind(self.actor)
            .bind(&self.clave).bind(&self.sequence).bind(&self.policy).bind(peer).bind(&signed.digest)
            .fetch_one(&mut *db).await)?;
        if !current || route()!=Some(peer) {return Err(blocked());}
        match phase_db {
            PhaseDb::Standard(db)=>{
                drop(db);
                if !permitted(self.doc.target.company) {return Err(blocked());}
            }
            #[cfg(all(feature="lab",feature="lab-multi"))]
            PhaseDb::Scope(mut tx,approval)=>{
                if peer!="SIMULATOR_TLS" || !secure() || approval!=scoped::approve(&mut tx,self).await? {
                    return Err(blocked());
                }
                lab_probe!("commit.validated",op, tx.commit().await)?;
            }
        }
        if secure() {
            Ok(https::call(provider,self,body,&token,&raw,supplier.as_ref().map_or(signed.bytes.as_slice(),|s|s.as_bytes())).await)
        } else {
            Ok(provider.call(self, body, &token).await)
        }
    }
}

fn lease_seconds(phase: &str, configured: f64, simulator: bool) -> f64 {
    // The immutable policy is validated in [2,300]. MR preparation
    // gets a larger initial slot. An expired lease is never extended in place.
    if simulator && phase == "PREPARE_MR" { configured.max(120.0) } else { configured }
}

#[test]
fn t09_only_preparation_has_a_longer_slot() {
    for phase in ["TOKEN","VALIDATE","POST","QUERY"] {
        assert_eq!(lease_seconds(phase, 30., true), 30.);
    }
    assert_eq!(lease_seconds("PREPARE_MR", 30., false), 30.);
    assert_eq!(lease_seconds("PREPARE_MR", 30., true), 120.);
    assert_eq!(lease_seconds("PREPARE_MR", 300., true), 300.);
}

async fn tick(
    pool: &PgPool, provider: &Provider, owner: Uuid, company: Uuid, control: &mut Control,
) -> Result<bool> {
    tick_inner(pool,provider,owner,company,control,
        #[cfg(feature="lab-multi")] None,
    ).await
}

async fn tick_inner(
    pool: &PgPool, provider: &Provider, owner: Uuid, company: Uuid, control: &mut Control,
    #[cfg(feature="lab-multi")] mut selected:Option<live::Selection>,
) -> Result<bool> {
lab_span!("tick");
    #[cfg(all(feature="lab",feature="lab-multi"))]
    let mut slot_trace=observation::Slot::offer(owner,company);
    #[cfg(feature="lab-multi")]
    crate::activation::offer(owner,company);
    // Never leave an advisory lock waiter in PostgreSQL after local
    // cancellation. Each failed attempt releases its transaction and pool
    // connection before sleeping. Contention is not a successful empty poll.
    let mut retry = 100;
    let mut tx = loop {
        if control.stopping() { return Ok(false); }
        #[cfg(feature="lab-multi")]
        if let Some(choice)=&mut selected {
            // In this branch the coordinator holds *both* admission locks
            // and the local permit. They are never inferred from a hint.
            break choice.take_transaction()?;
        }
        let mut candidate = lab_probe!("begin.admission",op, pool.begin().await)?;
        let acquired: bool = lab_probe!("lock.issuer",fetch_one, sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock(hashtextextended($1,7))",
        )
        .bind(company.to_string())
        .fetch_one(&mut *candidate)
        .await)?;
        #[cfg(all(feature="lab",feature="lab-multi"))]
        let acquired=acquired && (!scoped::active() || scoped::slot(&mut candidate).await?);
        if acquired { break candidate; }
        lab_probe!("rollback.busy",op, candidate.rollback().await)?;
        #[cfg(feature = "lab")]
        if retry == 100 { eprintln!("billing: issuer admission busy"); }
        tokio::select! {
            biased;
            _ = control.stopped() => return Ok(false),
            _ = sleep(Duration::from_millis(retry)) => (),
        }
        retry = (retry * 2).min(500);
    };
    // A fresh statement after acquiring the same issuer lock sees the
    // current admission limits. Keep it through the reservation commit.
    if control.stopping() { return Ok(false); }
    let claim=CLAIM;
    #[cfg(all(feature="lab",feature="lab-multi"))]
    let claim=if scoped::active() {scoped::CLAIM_V2} else {claim};
    #[cfg(all(feature="lab",feature="lab-multi"))]
    slot_trace.reason("claim_error");
    #[cfg(feature="lab-multi")]
    let claim=if selected.is_some() {live::CLAIM} else {claim};
    let query=sqlx::query(claim)
        .bind(company)
        .bind(route().ok_or_else(blocked)?)
        .bind(approved_order());
    #[cfg(feature="lab-multi")]
    let query=if let Some(s)=selected.as_ref() {
        let h=s.permit.hint();
        query.bind(h.job).bind(s.version).bind(&s.phase).bind(h.application).bind(live::CAP)
    } else {query};
    let Some(row) = lab_probe!("claim",fetch_optional, query.fetch_optional(&mut *tx).await)?
    else {
        #[cfg(all(feature="lab",feature="lab-multi"))]
        slot_trace.reason("no_row");
        lab_probe!("commit.empty",op, tx.commit().await)?;
        return Ok(false);
    };
    let expired = row.try_get::<Option<Uuid>, _>("owner_id")?.is_some();
    let old = row.try_get::<bool, _>("too_old")?;
    let terminal = row.try_get::<bool, _>("terminal")?;
    let mut job = Job::from(row, owner)?;
    #[cfg(feature="lab-multi")]
    if let Some(s)=selected.as_ref() {s.check(&job)?;}
    #[cfg(all(feature="lab",feature="lab-multi"))]
    slot_trace.claim(&job);
    #[cfg(feature="lab-multi")]
    crate::activation::claimed(job.doc.id,company,job.id,job.version,&job.phase);
    #[cfg(all(feature="lab",feature="lab-multi"))]
    let approval=if scoped::active() {
        if job.doc.target.company!=company {return Err(blocked());}
        let Some(proof)=scoped::provisional(&mut tx,&job,selected.is_some()).await? else {
            slot_trace.reason("deferred_authority");
            return live::discard(tx.rollback()).await;
        };
        Some(proof)
    } else {None};
    if secure() {
        permit::job(&mut tx,job.id,job.doc.id,job.actor,job.mr()).await?;
    }
    if job.mr() && signing::mr_pending(job.id)? {
        lab_probe!("rollback.fence",op, tx.rollback().await)?;
        return Ok(false);
    }
    if job.single() {
        job.policy["single"] = json!(true)
    }
    if terminal {
        #[cfg(all(feature="lab",feature="lab-multi"))]
        slot_trace.reason("terminal");
        sqlx::query("UPDATE fiscal_attempts SET result='TERMINAL',finished_at=clock_timestamp() WHERE job_id=$1 AND finished_at IS NULL")
          .bind(job.id).execute(&mut *tx).await?;
        sqlx::query("UPDATE fiscal_jobs SET result='TERMINAL',owner_id=NULL,lease_until=NULL,resolved_at=now() WHERE id=$1")
            .bind(job.id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(true);
    }
    if expired {
        #[cfg(all(feature="lab",feature="lab-multi"))]
        slot_trace.reason("expired_lease");
        job.version -= 1;
        job.attempt -= 1;
        let out = job.ambiguous("ERROR_LEASE_EXPIRED", 0);
        if old {
            provider.discard(&job, job.token);
        }
        finish(pool, tx, &job, out, Completion::Expired { old }).await?;
        return Ok(true);
    }
    let blocked_post =
        job.phase == "POST" && (job.single() && job.posts > 0 || job.uncertain || job.acknowledged);
    let limit = job.review_limits[&job.phase]
        .as_i64()
        .or_else(|| job.policy[&job.phase].as_i64())
        .ok_or_else(blocked)?;
    let over = i64::from(job.attempt) > limit;
    if old || over || blocked_post {
        #[cfg(all(feature="lab",feature="lab-multi"))]
        slot_trace.reason(if old {"age"} else if over {"phase_limit"} else {"post_blocked"});
        provider.discard(&job, job.token);
        finish(
            pool,
            tx,
            &job,
            Outcome::review(if old { "ERROR_MAX_AGE" } else { "ERROR_LIMIT" }),
            Completion::Local,
        )
        .await?;
        return Ok(true);
    }
    if secure() && job.phase=="POST" {
        // Do not consume the reservation if the token was rotated or expired
        // between absence proof and claim. Re-check absence on the new token.
        let raw={
            #[cfg(all(feature="lab",feature="lab-multi"))]
            if let Some(scope)=&approval {Some(scope.material().await?)} else {
                credentials(&mut tx,job.doc).await.ok().and_then(|name|env::var(name).ok())
            }
            #[cfg(not(all(feature="lab",feature="lab-multi")))]
            credentials(&mut tx,job.doc).await.ok().and_then(|name|env::var(name).ok())
        };
        if raw.as_deref().and_then(|secret|provider.token(&job,secret)).is_none(){
            #[cfg(all(feature="lab",feature="lab-multi"))]
            slot_trace.reason("token_unavailable");
            lab_probe!("post.renew",execute, sqlx::query("UPDATE fiscal_jobs SET phase='TOKEN',continuation='VALIDATE' WHERE id=$1")
                .bind(job.id).execute(&mut *tx).await)?;
            lab_probe!("commit.renew",op, tx.commit().await)?;
            return Ok(true)
        }
        let reserved=lab_probe!("post.reserve",execute, sqlx::query("UPDATE fiscal_tls_orders o SET post_reserved_at=clock_timestamp(),post_lease=$2
            FROM fiscal_work w LEFT JOIN fiscal_documents d ON d.id=w.document_id AND w.receiver_message_id IS NULL
            WHERE o.job_id=$1 AND o.job_id=w.id AND o.tenant_id=w.tenant_id AND o.company_id=w.company_id AND o.route=$3
            AND o.clave=w.clave AND (
              (o.document_id=d.id AND o.idempotency_key=d.idempotency_key AND o.signed_sha256=w.signed_digest)
              OR ($3 IN ('SIMULATOR_TLS','STAG') AND o.receiver_message_id=w.receiver_message_id AND o.receiver_sequence=w.sequence
                AND EXISTS (SELECT FROM receiver_artifacts a JOIN receiver_message_keys k ON k.operation_id=a.message_id
                  WHERE a.message_id=w.receiver_message_id AND a.kind='SIGNED_XML' AND a.sha256=o.signed_sha256
                    AND k.tenant_id=w.tenant_id AND k.company_id=w.company_id AND k.environment='SANDBOX'
                    AND o.idempotency_key=(CASE WHEN $3='SIMULATOR_TLS' THEN 'sim-mr-' ELSE 'rust-mr-' END)||k.key::text)))
            AND o.validated_at IS NOT NULL AND o.post_reserved_at IS NULL AND NOT w.uncertain
            AND w.post_count=0 AND w.query_count=0 AND NOT w.acknowledged
            AND EXISTS(SELECT FROM fiscal_attempts a WHERE a.job_id=w.id AND a.lease_version=w.lease_version
                       AND a.phase='VALIDATE' AND a.result='VALIDATED' AND a.http_status IN (400,404))")
            .bind(job.id).bind(job.version).bind(route()).execute(&mut *tx).await)?;
        if reserved.rows_affected()!=1 {
            #[cfg(all(feature="lab",feature="lab-multi"))]
            slot_trace.reason("reservation_guard");
            finish(pool,tx,&job,Outcome::review("ERROR_RESERVATION"),Completion::Local).await?;
            return Ok(true)
        }
    }
    // Reserve a possible transmission until the fenced completion commits
    // positive evidence of no write. Phase budgets use fiscal_attempts instead.
    lab_probe!("reserve.job",execute, sqlx::query("UPDATE fiscal_jobs SET owner_id=$2,lease_version=$3,lease_until=clock_timestamp()+make_interval(secs=>$4),
       policy=$5,post_count=post_count+(phase='POST')::int,query_count=query_count+(phase='QUERY')::int WHERE id=$1")
       .bind(job.id).bind(owner).bind(job.version).bind(lease_seconds(&job.phase, job.policy["LEASE"].as_f64().ok_or_else(blocked)?, enabled())).bind(&job.policy).execute(&mut *tx).await)?;
    lab_probe!("reserve.attempt",execute, sqlx::query(
        "INSERT INTO fiscal_attempts(job_id,attempt,owner_id,lease_version,phase,phase_attempt)
        VALUES($1,$2,$3,$4,$5,$6)",
    )
    .bind(job.id)
    .bind(job.version as i32)
    .bind(owner)
    .bind(job.version)
    .bind(&job.phase)
    .bind(job.attempt)
    .execute(&mut *tx)
    .await)?;
    if job.phase == "POST" {
        lab_probe!("reserve.submission",execute, sqlx::query("UPDATE fiscal_submissions SET status='SUBMITTING',attempt_count=j.post_count,version=version+1,
         updated_at=timezone('UTC',clock_timestamp()) FROM fiscal_jobs j WHERE j.id=$1 AND fiscal_submissions.id=j.submission_id")
         .bind(job.id).execute(&mut *tx).await)?;
    }
    // Until this commit the claim is provisional. After it, complete and
    // fence the entire phase even if termination arrives during transport.
    if control.stopping() {
        lab_probe!("rollback.shutdown",op, tx.rollback().await)?;
        #[cfg(all(feature="lab",feature="lab-multi"))]
        slot_trace.reason("shutdown");
        return Ok(false);
    }
    #[cfg(all(feature="lab",feature="lab-multi"))]
    if let Some(scope)=&approval {
        if selected.is_some() {
            if let Some(reason)=live::stop_reason(
                scope,scoped::provisional(&mut tx,&job,true),control,
            ).await? {
                slot_trace.reason(reason);
                return live::discard(tx.rollback()).await;
            }
        } else if scope!=&scoped::approve(&mut tx,&job).await? {
            return Err(blocked());
        }
    }
    #[cfg(all(feature="lab",feature="lab-multi"))]
    slot_trace.committing();
    lab_probe!("commit.reserve",op, tx.commit().await)?;
    #[cfg(all(feature="lab",feature="lab-multi"))]
    slot_trace.reserved();
    #[cfg(feature="lab-multi")]
    crate::activation::point("reserved");
    #[cfg(feature="lab-multi")]
    if let Some(s)=&mut selected {s.admitted();}
    #[cfg(all(feature="lab",feature="lab-multi"))]
    let execution=if let Some(scope)=approval {
        async {
            let mut phase=lab_probe!("begin.dispatch",op, pool.begin().await)?;
            let (signed,raw)=scope.verify(&mut phase,&job).await?;
            job.execute_ready(PhaseDb::Scope(phase,scope),provider,signed,raw).await
        }.await
    } else {
        job.execute(pool,provider).await
    };
    #[cfg(not(all(feature="lab",feature="lab-multi")))]
    let execution=job.execute(pool,provider).await;
    let out = match execution {
        // Successful MR preparation has already committed the artifact, attempt,
        // projection and TOKEN transition together. Never complete it twice.
        Ok(out) if job.phase == "PREPARE_MR" && out.code == "SIGNED" => return Ok(true),
        Ok(out) => out,
        Err(error) if job.phase == "PREPARE_MR" && matches!(error.code.as_str(),
            "PREPARATION_LEASE_LOST" | "PREPARATION_COMMIT_UNCERTAIN") => {
            eprintln!("preparation fenced: {}", error.code);
            return Ok(true);
        }
        Err(error) => {
            // Never project a local failure or release a pending publication.
            if job.phase == "PREPARE_MR" && signing::mr_pending(job.id)? {
                return Err(error);
            }
            eprintln!("local check: {}", error.code);
            // The HTTP adapter always returns an Outcome, including for
            // partial writes. Err here comes only from local prerequisites.
            if secure() && job.phase=="POST" {
                job.unknown("ERROR_LOCAL_CHECK",0)
            } else {
                Outcome::review("ERROR_LOCAL_CHECK").unsent()
            }
        }
    };
    let authenticated = out.code == "AUTHENTICATED";
    #[cfg(all(feature="lab",feature="lab-multi"))]
    let phase_result=out.code;
    let terminal = out.next.is_empty();
    let tx = lab_probe!("begin.finish",op, pool.begin().await)?;
    if finish(pool, tx, &job, out, Completion::Owned).await? {
        #[cfg(all(feature="lab",feature="lab-multi"))]
        slot_trace.finished(phase_result);
        #[cfg(feature="lab-multi")]
        crate::activation::point("finished");
        if authenticated || terminal {
            provider.discard(&job, job.token)
        }
    } else if authenticated {
        provider.discard(&job, job.version)
    }
    Ok(true)
}

enum Completion {
    Owned,
    Expired { old: bool },
    Local,
}

// The same transaction owns the lease, records evidence, projects v1/MR
// state, and either schedules a successor or resolves the operation.
async fn finish(
    pool: &PgPool,
    mut tx: Transaction<'_, Postgres>,
    j: &Job,
    mut out: Outcome,
    completion: Completion,
) -> Result<bool> {
lab_span!("finish");
    let owned = matches!(completion, Completion::Owned);
    let expired_old = matches!(completion, Completion::Expired { old: true });
    if owned
        && lab_probe!("finish.lock",fetch_optional, sqlx::query(
            "SELECT id FROM fiscal_jobs WHERE id=$1 AND owner_id=$2 AND lease_version=$3
        AND lease_until>clock_timestamp() AND result IS NULL FOR UPDATE",
        )
        .bind(j.id)
        .bind(j.owner)
        .bind(j.version)
        .fetch_optional(&mut *tx)
        .await)?
        .is_none()
    {
        return Ok(false);
    }
    let alive = if j.mr() {
        sqlx::query("SELECT id FROM receiver_messages WHERE id=$1 AND delivery_status<>'FINISHED' FOR UPDATE")
            .bind(j.doc.id).fetch_optional(&mut *tx).await?.is_some()
    } else {
        lab_probe!("finish.document",fetch_optional, sqlx::query("SELECT s.id FROM fiscal_submissions s JOIN fiscal_documents d ON d.id=s.fiscal_document_id
            WHERE d.id=$1 AND d.status='READY_TO_SUBMIT' AND s.status NOT IN ('ACCEPTED','REJECTED','SUPERSEDED') FOR UPDATE OF s,d")
            .bind(j.doc.id).fetch_optional(&mut *tx).await)?.is_some()
    };
    if !alive {
        return Ok(false);
    }
    let mut files = signing::Publication::default();
    if let Some(xml) = out.xml.as_deref() {
        let valid: bool = lab_probe!("finish.evidence",fetch_one, sqlx::query_scalar(include_str!("evidence.sql"))
            .bind(xml)
            .bind(&j.clave)
            .bind(if j.mr() { Some(&j.sequence) } else { None })
            .bind(if out.code == "ACCEPTED" { "1" } else { "3" })
            .fetch_one(&mut *tx)
            .await)?;
        if !valid {
            out = Outcome::review("ERROR_EVIDENCE")
        } else {
            signing::save_response(&mut tx, &mut files, j.doc, &j.sequence, xml).await?;
        }
    }
    // A lost overdue lease keeps its own attempt evidence. In that same
    // transaction the cursor and audit report age, without a new attempt.
    let code = if expired_old {
        "ERROR_MAX_AGE"
    } else {
        out.code
    };
    let result = if expired_old {
        Some("REVIEW")
    } else if out.xml.is_some() {
        Some(out.code)
    } else if out.next.is_empty() {
        Some("REVIEW")
    } else {
        None
    };
    let continuation = if out.next == "TOKEN" && j.phase != "TOKEN" && j.phase != "PREPARE_MR" {
        &j.phase
    } else if out.next == "QUERY" {
        "QUERY"
    } else {
        &j.continuation
    };
    let release_post = !secure() && owned && j.phase == "POST" && out.before_write;
    let possible_post =
        j.phase == "POST" && !release_post && !matches!(completion, Completion::Local);
    let ack = out.code == "ACKNOWLEDGED";
    let unknown = j.phase == "POST" && out.next == "QUERY" && !ack;
    let changed=lab_probe!("finish.job_notify",execute, sqlx::query("UPDATE fiscal_jobs SET result=$2,last_code=$3,continuation=$4,location=coalesce($5,location),
        phase=coalesce(nullif($6,''),phase),lease_until=NULL,owner_id=NULL,
        token_version=CASE WHEN $3='AUTHENTICATED' THEN lease_version ELSE token_version END,
        run_at=CASE WHEN $2='REVIEW' AND $7::bigint=0 THEN run_at
            ELSE greatest(run_at,clock_timestamp()+$7::bigint*interval '1 millisecond') END,
        post_count=post_count-$13::int,policy=coalesce(policy,$14),
        acknowledged=acknowledged OR $8,uncertain=(uncertain OR $9) AND ($2 IS NULL OR $2='REVIEW'),
        resolved_at=CASE WHEN $2 IS NOT NULL THEN clock_timestamp() END
        WHERE id=$1 AND (NOT $10 OR (owner_id=$11 AND lease_version=$12 AND lease_until>clock_timestamp()))")
        .bind(j.id).bind(result).bind(code).bind(continuation).bind(&out.location).bind(&out.next).bind(out.delay)
        .bind(ack).bind(unknown).bind(owned).bind(j.owner).bind(j.version).bind(i32::from(release_post)).bind(&j.policy).execute(&mut *tx).await)?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    if secure(){
        let stored=lab_probe!("finish.tls",execute, sqlx::query("UPDATE fiscal_tls_orders SET
            validated_at=CASE WHEN $2='VALIDATED' THEN clock_timestamp() ELSE validated_at END,
            acknowledged_at=CASE WHEN $2='ACKNOWLEDGED' THEN clock_timestamp() ELSE acknowledged_at END,
            verified_at=CASE WHEN $3::text IS NOT NULL THEN clock_timestamp() ELSE verified_at END,
            authority_sha256=coalesce($3,authority_sha256),response_sha256=coalesce($4,response_sha256),
            warning_53=warning_53 OR $5 WHERE job_id=$1 AND route=$6")
            .bind(j.id).bind(out.code)
            .bind(out.authority.as_ref().map(|a|a.0.as_str()))
            .bind(out.authority.as_ref().map(|a|a.2.as_str()))
            .bind(out.authority.as_ref().is_some_and(|a|a.1)).bind(route()).execute(&mut *tx).await)?;
        if stored.rows_affected()!=1{return Err(blocked())}
    }
    let recorded=lab_probe!("finish.attempt",execute, sqlx::query("UPDATE fiscal_attempts a SET result=$2,finished_at=clock_timestamp(),
        next_at=CASE WHEN j.result IS NULL THEN j.run_at END,next_phase=nullif($3,''),http_status=$4,provider_body_sha256=$6
        FROM fiscal_jobs j WHERE j.id=$1 AND a.job_id=j.id AND a.lease_version=$5 AND a.finished_at IS NULL")
        .bind(j.id).bind(out.code).bind(&out.next).bind(out.http).bind(j.version).bind(&out.response_digest).execute(&mut *tx).await)?;
    if owned && recorded.rows_affected() != 1 {
        // Never free a transmission slot without a durable attempt record.
        lab_probe!("rollback.lost",op, tx.rollback().await)?;
        return Ok(false);
    }
    if result == Some("REVIEW") {
        sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,actor,action,resource,event_class,metadata,correlation_id)
            VALUES(gen_random_uuid(),$1,$2,'billing-worker','submission.review-required',$3,'FISCAL_AUDIT',jsonb_build_object('code',$4::text),$5)")
            .bind(j.doc.tenant).bind(j.doc.target.company).bind(j.id.to_string()).bind(code).bind(j.correlation.to_string()).execute(&mut *tx).await?;
    }
    if j.mr() {
        sqlx::query("UPDATE receiver_messages SET delivery_status=CASE WHEN j.result='REVIEW' THEN 'MANUAL_REVIEW'
            WHEN j.result IS NOT NULL THEN 'FINISHED' WHEN j.phase='PREPARE_MR' THEN 'QUEUED'
            WHEN j.phase='QUERY' OR j.continuation='QUERY' THEN 'RECONCILING' WHEN j.last_code LIKE 'ERROR_%' THEN 'RETRY_PENDING' ELSE 'IN_PROGRESS' END,
            hacienda_status=CASE WHEN j.result IN ('ACCEPTED','REJECTED') THEN j.result WHEN j.last_code='ACKNOWLEDGED' THEN 'RECEIVED'
            WHEN j.last_code='PROCESSING' THEN 'PROCESSING' ELSE hacienda_status END
            FROM fiscal_jobs j WHERE j.id=$1 AND receiver_messages.id=j.receiver_message_id")
            .bind(j.id).execute(&mut *tx).await?;
    } else {
        lab_probe!("finish.submission",execute, sqlx::query(include_str!("project.sql"))
            .bind(j.id)
            .bind(out.http)
            .bind(possible_post)
            .execute(&mut *tx)
            .await)?;
        if out.xml.is_some() {
            lab_probe!("finish.document_status",execute, sqlx::query(r#"UPDATE fiscal_documents SET status=$2::text::"FiscalDocumentStatus",updated_at=timezone('UTC',clock_timestamp()) WHERE id=$1"#)
                .bind(j.doc.id).bind(out.code).execute(&mut *tx).await)?;
        }
    }
    let xid = files.seal(&mut tx).await?;
    if let Err(err) = lab_probe!("commit.finish",op, tx.commit().await) {
        if let Ok(mut db) = pool.acquire().await {
            files.resolve(&mut db, &xid).await
        }
        return Err(err.into());
    }
    Ok(true)
}

#[cfg(all(test,feature="lab"))]
mod tls_tests;

#[cfg(all(test,feature="lab"))]
mod cl01_tests;
