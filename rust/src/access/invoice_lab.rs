//! FE-only identity for the isolated synthetic clone. Never an issuance grant.
use super::{Denied, Environment, Operation, Target};
use crate::{auth::{InvoiceApplicant, LockedKey}, emission::delivery};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use std::env;
use uuid::Uuid;
#[path="issuer_readiness_lab.rs"]
pub(crate) mod issuer;

fn deny() -> Denied { Denied::new(403, "FISCAL_ISSUANCE_BLOCKED") }

pub(crate) fn enabled() -> bool {
    env::var("BILLING_LAB_SCOPE").as_deref() == Ok("ba01-scope")
        && env::var("BILLING_TRANSPORT").as_deref() == Ok("SIMULATOR_TLS")
        && delivery::simulation() && delivery::enabled()
        && env::var_os("DEMO_STAG_PROTECTED_COMPANY_ID").is_none()
}

pub(crate) fn candidate(target: Target, scoped: bool, resource: &str, order: &str) -> bool {
    enabled() && scoped && resource == "invoices" && !target.company.is_nil()
        && matches!(target.environment, Environment::Sandbox)
        && order.strip_prefix("sim-cobros-").is_some_and(|suffix| {
            Uuid::parse_str(suffix).is_ok_and(|v| !v.is_nil() && v.to_string() == suffix)
        })
}

#[derive(PartialEq)]
pub(crate) struct Resolution {
    pub actor: Uuid,
    pub tenant: Uuid,
    pub company: Uuid,
    pub consumer: Uuid,
    pub association: Uuid,
    pub point: Uuid,
    pub version: i64,
    revisions: Value,
    read_only: bool,
    worker: bool,
}

type Tx<'a> = Transaction<'a, Postgres>;

async fn snapshot(
    tx: &mut Tx<'_>, proof: &InvoiceApplicant<'_>, target: Target, point: Option<&str>,
    read_only: bool,
) -> Result<Resolution, Denied> {
    actor_snapshot(tx,proof.id(),target,point,read_only,false).await?.ok_or_else(deny)
}

// Only a durable v2 submission, never caller-provided header fields. Check
// the actor-to-job link independently before resolving its locked grant.
pub(crate) async fn worker_scope(
    tx:&mut Tx<'_>, job:Uuid, actor:Uuid, target:Target, point:&str,
) -> Result<Option<Resolution>,Denied> {
lab_span!("scope.worker");
    if !enabled() || !matches!(target.environment,Environment::Sandbox)
        || env::var("BILLING_PROCESS").as_deref()!=Ok("worker") { return Err(deny()); }
    let linked:bool=lab_probe!("scope.link",fetch_one, sqlx::query_scalar("SELECT EXISTS(
        SELECT FROM fiscal_jobs j JOIN fiscal_tls_orders o ON o.job_id=j.id
        JOIN billing_lab_grants g ON g.actor=j.actor_id AND g.company_id=o.company_id
          AND g.tenant_id=o.tenant_id AND g.association_id=o.association_id
        JOIN api_keys k ON k.id=g.actor AND k.tenant_id=g.tenant_id
        WHERE j.id=$1 AND j.actor_id=$2 AND o.company_id=$3 AND o.route='SIMULATOR_TLS'
          AND j.policy->>'transport'='SIMULATOR_TLS' AND o.document_id IS NOT NULL
          AND j.submission_id IS NOT NULL AND j.receiver_message_id IS NULL AND j.result IS NULL
          AND 'transport'=ANY(g.operations) AND 'emit'=ANY(g.operations)
          AND 'read_own'=ANY(g.operations) AND 'invoices:read'=ANY(k.scopes))")
        .bind(job).bind(actor).bind(target.company).fetch_one(&mut **tx).await)?;
    if !linked {return Ok(None);}
    actor_snapshot(tx,actor,target,Some(point),false,true).await
}

async fn actor_snapshot(
    tx:&mut Tx<'_>, actor:Uuid, target:Target, point:Option<&str>, read_only:bool,worker:bool,
) -> Result<Option<Resolution>,Denied> {
    let rows = lab_probe!("scope.actor",fetch_all, sqlx::query_as::<_, (Uuid,Uuid,Uuid,Uuid,i64,Value)>(include_str!("invoice_lab.sql"))
        .bind(actor).bind(target.company).bind(point)
        .bind(if read_only { Operation::ReadInvoiceIdentity.policy().1 } else { Operation::Invoice.policy().1 })
        .bind(read_only)
        .fetch_all(&mut **tx).await)?;
    // No match is distinct from a query error or ambiguous ownership.
    // Only the provisional LAB worker may seek a positive local denial.
    if worker && rows.is_empty() {return Ok(None);}
    let [row] = rows.as_slice() else { return Err(deny()); };
    Ok(Some(Resolution {
        actor, company: target.company, tenant: row.0, read_only, worker,
        consumer: row.1, association: row.2, point: row.3, version: row.4, revisions: row.5.clone(),
    }))
}

pub(crate) async fn resolve(
    tx: &mut Tx<'_>, proof: &InvoiceApplicant<'_>, target: Target, point: Option<&str>,
) -> Result<Resolution, Denied> {
    resolve_for(tx,proof,target,point,false).await
}

pub(crate) async fn resolve_for(
    tx: &mut Tx<'_>, proof: &InvoiceApplicant<'_>, target: Target, point: Option<&str>, read_only:bool,
) -> Result<Resolution, Denied> {
lab_span!("scope.resolve");
    if !enabled() || !matches!(target.environment, Environment::Sandbox) { return Err(deny()); }
    // Match v1 lock order. Wait for company/identity changes before taking
    // the grant snapshot. Never convert the V2 proof into a v1 key.
    let locked = lab_probe!("scope.lock_actor",fetch_optional, sqlx::query_as::<_, LockedKey>(
        "SELECT k.id,k.key_prefix,k.key_hash,k.tenant_id,k.environment::text,k.integration_profile,
            k.status<>'ACTIVE' OR k.revoked_at IS NOT NULL,
            coalesce(k.expires_at<=clock_timestamp(),false)
         FROM api_keys k JOIN tenants t ON t.id=k.tenant_id
         JOIN api_key_companies a ON a.api_key_id=k.id
         JOIN companies c ON c.id=a.company_id AND c.tenant_id=t.id
         WHERE k.id=$1 AND c.id=$2 AND k.integration_profile='billing-consumer-v2'
           AND k.environment='TEST' AND t.slug IN ('ba08-lab-0','ba08-lab-1')
         FOR UPDATE OF c FOR SHARE OF t,k,a")
        .bind(proof.id()).bind(target.company)
        .fetch_optional(&mut **tx).await)?.ok_or_else(deny)?;
    proof.recheck(&locked).map_err(|_| deny())?;
    let scope = snapshot(tx, proof, target, point, read_only).await?;
    revalidate(tx, proof, target, point, &scope).await?;
    Ok(scope)
}

pub(crate) async fn revalidate(
    tx: &mut Tx<'_>, proof: &InvoiceApplicant<'_>, target: Target, point: Option<&str>,
    expected: &Resolution,
) -> Result<(), Denied> {
lab_span!("scope.recheck");
    // Fresh statement under the same transaction after any grant/point wait.
    if !enabled() || !matches!(target.environment, Environment::Sandbox)
        || expected != &snapshot(tx,proof,target,point,expected.read_only).await? { return Err(deny()); }
    Ok(())
}

// Check the installed schema before the LAB listener binds. The command
// repeats the checksum and role checks in its own transaction.
pub(crate) async fn catalog_ready(pool: &PgPool) -> bool {
    enabled() && sqlx::query_scalar::<_,bool>(
        "SELECT current_user='vt06' AND current_database()='vt06'
            AND to_regclass('public.billing_lab_grants') IS NOT NULL
            AND EXISTS(SELECT FROM _sqlx_migrations WHERE version=708 AND success
              AND encode(checksum,'hex')='d80fd5946c75630a90e2888f7761e20bdad093ece3c44d6d753a86790c7105498fd19b070606d49feab35e8fd30444ee')")
        .fetch_one(pool).await.unwrap_or(false)
}

// Preserve F1's rollback test separately from command processing.
#[cfg(test)]
pub(crate) async fn preview(
    pool: &PgPool, headers: &axum::http::HeaderMap, target: Target, point: Option<&str>,
) -> Result<(),Denied> {
    let proof = InvoiceApplicant::verify(headers,pool).await.map_err(|_| deny())?;
    let mut tx = pool.begin().await?;
    let checked = resolve(&mut tx,&proof,target,point).await;
    tx.rollback().await?;
    checked?;
    Err(deny())
}

#[cfg(test)]
#[path="invoice_lab_tests.rs"]
pub(crate) mod tests;
