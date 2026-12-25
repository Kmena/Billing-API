//! A single durable cursor per authorized operation. Only the worker drives
//! the network. Successful leases leave phase-specific append-only history.
use super::*;
use signing::Document;
use std::env;
use xml::Kind;
mod api;
mod provider;
mod worker;
pub(super) use api::{callback, submission};
pub use worker::run;

fn blocked() -> Denied {
    Denied::new(403, "FISCAL_ISSUANCE_BLOCKED")
}

pub fn simulation() -> bool {
    cfg!(feature = "lab")
        && env::var("NODE_ENV").as_deref() == Ok("test")
        && env::var("USE_REAL_HACIENDA").as_deref() == Ok("false")
        && env::var("EMAIL_USE_REAL").as_deref() == Ok("false")
}
pub(super) fn permitted(company: Uuid) -> bool {
    simulation()
        && env::var("BILLING_STAG_ALLOWED_COMPANY_ID").is_ok_and(|v| v == company.to_string())
        && !env::var("DEMO_STAG_PROTECTED_COMPANY_ID").is_ok_and(|v| v == company.to_string())
}

fn single() -> bool {
    env::var("SPEC10_SINGLE_STAG_POST").as_deref() != Ok("false")
}

const LIMITS: [(&str, i32, i32, i32); 10] = [
    ("PREPARE_MR", 2, 1, 5),
    ("TOKEN", 6, 1, 30),
    ("VALIDATE", 3, 1, 10),
    ("POST", 3, 1, 5),
    ("QUERY", 10, 1, 100),
    ("AGE", 86400, 1, 604800),
    ("DELAY_MS", 1000, 50, 60000),
    ("CAP_MS", 60000, 50, 3600000),
    ("LEASE", 30, 2, 300),
    ("CONCURRENCY", 1, 1, 16),
];

fn validate_policy(p: &Value) -> Result<()> {
    require(
        p["single"].is_boolean()
            && LIMITS.iter().all(|&(key, _, min, max)| {
                p[key]
                    .as_i64()
                    .is_some_and(|v| (i64::from(min)..=i64::from(max)).contains(&v))
            })
            && p["CAP_MS"].as_i64() >= p["DELAY_MS"].as_i64(),
        "INVALID_QUEUE_POLICY",
    )
}

/// Snapshot at admission, including the paused pg-boss handoff.
pub fn policy() -> Result<Value> {
    let mut p = json!({"single":single()});
    for (name, default, _, _) in LIMITS {
        let n = env::var(format!("BILLING_QUEUE_{name}"))
            .map_or(Some(default), |v| v.parse::<i32>().ok())
            .ok_or_else(blocked)?;
        p[name] = json!(n);
    }
    validate_policy(&p)?;
    Ok(p)
}

fn kind(ty: &str) -> Result<Kind> {
    Ok(match ty {
        "INVOICE" => Kind::Invoice,
        "CREDIT_NOTE" => Kind::CreditNote,
        "DEBIT_NOTE" => Kind::DebitNote,
        "RECEIVER_ACCEPT" => Kind::Accept,
        "RECEIVER_PARTIAL" => Kind::Partial,
        "RECEIVER_REJECT" => Kind::Reject,
        _ => return Err(blocked()),
    })
}

async fn eligible(
    db: &mut PgConnection,
    doc: Document,
    submitting: bool,
) -> Result<signing::Signed> {
    if !permitted(doc.target.company) || !matches!(doc.target.environment, Environment::Sandbox) {
        return Err(blocked());
    }
    if doc.preparation_status(db, submitting).await? != "READY_TO_SUBMIT" {
        return Err(blocked());
    }
    let signed = doc
        .existing(db)
        .await?
        .ok_or_else(|| bad("SIGNED_XML_ARTIFACT_REQUIRED"))?;
    if submitting {
        let fp:Option<String>=sqlx::query_scalar("SELECT fingerprint_sha256 FROM fiscal_signing_certificates
         WHERE id=$1 AND company_id=$2 AND tenant_id=$3 AND environment='SANDBOX'
         AND status='ACTIVE' AND replaced_by_id IS NULL AND valid_from <= timezone('UTC',clock_timestamp())
         AND active_from <= timezone('UTC',clock_timestamp()) AND valid_to>timezone('UTC',clock_timestamp())
         AND extracted_identity_number=(SELECT identification_number FROM companies WHERE id=$2 AND status='ACTIVE')")
            .bind(signed.certificate).bind(doc.target.company).bind(doc.tenant).fetch_optional(db).await?.flatten();
        EnvironmentSecrets
            .signing_material(doc.target, &fp.ok_or_else(blocked)?)
            .ok_or_else(blocked)?;
    }
    Ok(signed)
}

async fn credentials(db: &mut PgConnection, doc: Document) -> Result<String> {
    let reference: Option<String> = sqlx::query_scalar(
        "SELECT secret_reference FROM hacienda_connections
        WHERE tenant_id=$1 AND company_id=$2 AND environment='SANDBOX' AND status='CONNECTED'",
    )
    .bind(doc.tenant)
    .bind(doc.target.company)
    .fetch_optional(db)
    .await?;
    if !access::connection_available(doc.target, reference.as_deref(), &EnvironmentSecrets) {
        return Err(conflict("HACIENDA_CONNECTION_NOT_CONNECTED"));
    }
    reference.ok_or_else(blocked)
}
