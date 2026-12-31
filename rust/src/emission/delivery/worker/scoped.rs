//! Explicit LAB-only cohort. An untrusted schedule hint can never issue work.
use super::*;
use crate::access::invoice_lab::{self,Resolution};
#[cfg(test)]
mod tests;
type Tx<'a> = Transaction<'a,Postgres>;

const TURN:&str = concat!(
    include_str!("turn.sql"),"\n",include_str!("cohort.sql"),"\n",
    "GROUP BY w.company_id) SELECT company_id,wake_ms FROM turns
     ORDER BY greatest(wake_ms,0), company_id <= $2::uuid, company_id LIMIT 1"
);
pub(super) const CLAIM_V2:&str=concat!(
    include_str!("../claim.sql"),"\n",include_str!("../eligible.sql"),"\n",
    include_str!("cohort.sql"),"\n",
    "AND NOT EXISTS (SELECT FROM fiscal_jobs busy WHERE busy.result IS NULL
        AND busy.lease_until>statement_timestamp())\n",
    include_str!("../reserve.sql")
);

pub(super) fn active()->bool {
    env::var_os("BILLING_LAB_SCOPE").is_some()
}

pub(super) fn enabled()->bool {
    invoice_lab::enabled() && route()==Some("SIMULATOR_TLS") && simulation()
        && env::var("BILLING_PROCESS").as_deref()==Ok("worker")
}

pub(super) async fn recover(pool:&PgPool)->Result<Uuid> {
    if !enabled() || !wake::configured()? || !invoice_lab::catalog_ready(pool).await {
        return Err(blocked());
    }
    let last:Option<Uuid>=sqlx::query_scalar("SELECT o.company_id FROM fiscal_attempts a
        JOIN fiscal_tls_orders o ON o.job_id=a.job_id AND o.route='SIMULATOR_TLS'
        WHERE o.association_id IS NOT NULL
        ORDER BY a.started_at DESC,a.lease_version DESC,a.job_id DESC LIMIT 1")
        .fetch_optional(pool).await?;
    Ok(last.unwrap_or(Uuid::nil()))
}

pub(super) async fn turn(
    pool:&PgPool, health_company:Uuid, cursor:Uuid,
)->Result<Option<(Uuid,i64)>> {
    if !enabled() || !permitted(health_company) {return Err(blocked());}
    Ok(lab_probe!("pool.turn",fetch_optional, sqlx::query_as(TURN).bind(health_company).bind(cursor).fetch_optional(pool).await)?)
}

// Exclude concurrent admissions from another process of this clone.
// CLAIM_V2 checks for live leases again after taking this lock.
pub(super) async fn slot(tx:&mut Tx<'_>)->Result<bool> {
    if !enabled() {return Err(blocked());}
    Ok(lab_probe!("lock.serial",fetch_one, sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended('ba01-scope:serial',7))")
        .fetch_one(&mut **tx).await)?)
}

#[derive(PartialEq)]
pub(super) struct Approval {
    grant:Resolution,
    reference:String,
    fingerprint:String,
    certificate:Uuid,
    revisions:Value,
}

pub(super) async fn approve(tx:&mut Tx<'_>,j:&Job)->Result<Approval> {
    provisional(tx,j,false).await?.ok_or_else(blocked)
}

// Only an absent authorization accompanied by proof of a known suspension
// can be deferred. Neither SQL nor integrity failures map to this variant.
async fn absent(tx:&mut Tx<'_>,j:&Job,live:bool)->Result<Option<Approval>>{
    if !live || !enabled() {return Err(blocked());}
    let status:Vec<bool>=sqlx::query_scalar(include_str!("denial.sql"))
        .bind(j.id).bind(j.actor).bind(j.doc.id).bind(j.doc.tenant)
        .bind(j.doc.target.company).bind(&j.sequence).bind(&j.clave)
        .fetch_all(&mut **tx).await?;
    if status.as_slice()==[true] {Ok(None)} else {Err(blocked())}
}

pub(super) async fn provisional(tx:&mut Tx<'_>,j:&Job,live:bool)->Result<Option<Approval>> {
lab_span!("approve");
    if !enabled() || permitted(j.doc.target.company) || j.mr() || !j.single() || j.doc.kind!=Kind::Invoice
        || !matches!(j.phase.as_str(),"TOKEN"|"VALIDATE"|"POST"|"QUERY")
        || j.policy["transport"]!="SIMULATOR_TLS" || j.policy["single"]!=true
        || !digits(&j.sequence,20) || !digits(&j.clave,50)
        || j.clave[21..41]!=j.sequence || &j.sequence[8..10]!="01" {
        return Err(blocked());
    }
    let point=&j.sequence[..8];
    let Some(grant)=invoice_lab::worker_scope(tx,j.id,j.actor,j.doc.target,point).await? else {
        return absent(tx,j,live).await;
    };
    if grant.tenant!=j.doc.tenant {return Err(blocked());}
    let row=lab_probe!("approve.proof",fetch_optional, sqlx::query_as::<_,(String,String,String,Uuid,Value)>(include_str!("approval.sql"))
        .bind(j.id).bind(j.actor).bind(j.correlation).bind(&j.phase).bind(&j.policy)
        .bind(j.doc.id).bind(j.doc.tenant).bind(j.doc.target.company).bind(grant.point)
        .bind(grant.association).bind(grant.consumer).bind(&j.sequence).bind(&j.clave)
        .bind(&j.signed).fetch_optional(&mut **tx).await)?.ok_or_else(blocked)?;
    if !invoice_lab::candidate(j.doc.target,true,"invoices",&row.0) {return Err(blocked());}
    let Some(current)=invoice_lab::worker_scope(tx,j.id,j.actor,j.doc.target,point).await? else {
        return absent(tx,j,live).await;
    };
    if grant!=current {return Err(blocked());}
    Ok(Some(Approval{grant,reference:row.1,fingerprint:row.2,certificate:row.3,revisions:row.4}))
}

impl Approval {
    pub(super) async fn material(&self)->Result<String> {
    lab_span!("approve.material");
        invoice_lab::issuer::delivery_packet(&self.grant,&self.reference,&self.fingerprint)
            .await.ok_or_else(blocked)
    }

    pub(super) async fn verify(
        &self,tx:&mut Tx<'_>,j:&Job,
    )->Result<(signing::Signed,String)> {
    lab_span!("verify");
        if self!=&approve(tx,j).await? {return Err(blocked());}
        let submitting=j.phase!="QUERY" && j.continuation!="QUERY";
        let (signed,active)=signed_evidence(tx,j.doc,submitting).await?;
        if signed.certificate!=self.certificate || Some(&signed.digest)!=j.signed.as_ref()
            || (submitting && active.as_ref()!=Some(&self.fingerprint)) {return Err(blocked());}
        let raw=self.material().await?;
        Ok((signed,raw))
    }
}
