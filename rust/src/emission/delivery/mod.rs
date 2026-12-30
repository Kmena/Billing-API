//! A single durable cursor per authorized operation. Only the worker drives
//! the network. Successful leases leave phase-specific append-only history.
use super::*;
use signing::Document;
use std::env;
use xml::Kind;
mod api;
pub(super) mod permit;
mod provider;
mod https;
mod worker;
pub(super) use api::{callback, submission};
pub use worker::run;
pub(crate) use worker::Processor;
#[cfg(not(feature = "lab"))]
pub use worker::preflight_read_only;

fn blocked() -> Denied {
    Denied::new(403, "FISCAL_ISSUANCE_BLOCKED")
}

pub fn simulation() -> bool {
    cfg!(feature = "lab")
        && env::var("NODE_ENV").as_deref() == Ok("test")
        && env::var("USE_REAL_HACIENDA").as_deref() == Ok("false")
        && env::var("EMAIL_USE_REAL").as_deref() == Ok("false")
}
// Executables built for the laboratory contain only the simulator origin.
// Outside the lab, require an explicit SANDBOX issuer and one approved
// order before creation. No runtime fallback between peers.
fn approved_order() -> Option<String> { permit::order() }

pub(in crate::emission) fn route() -> Option<&'static str> {
    // A partially removed TLS profile cannot implicitly select legacy HTTP.
    if simulation() && ["BILLING_STAG_ORDER_IDEMPOTENCY","BILLING_STAG_AUTHORIZATION"].iter().any(|key|env::var_os(key).is_some()) {
        return None;
    }
    match env::var("BILLING_TRANSPORT").as_deref() {
        Err(env::VarError::NotPresent) if simulation()
            && env::var_os("BILLING_HACIENDA_CERT_SHA256").is_none() => Some("SIMULATOR_HTTP"),
        Ok("SIMULATOR_TLS") if simulation()
            && env::var_os("BILLING_SIMULATOR_PORT").is_none() => Some("SIMULATOR_TLS"),
        Ok("STAG") if !cfg!(feature = "lab")
            && env::var("NODE_ENV").as_deref()==Ok("staging")
            && env::var("USE_REAL_HACIENDA").as_deref()==Ok("true")
            && env::var("EMAIL_USE_REAL").as_deref()==Ok("false")
            && env::var("SPEC10_SINGLE_STAG_POST").as_deref()==Ok("true")
            && env::var_os("BILLING_SIMULATOR_PORT").is_none()
            && env::var_os("BILLING_SIMULATED_ADJUSTMENTS").is_none()
            && approved_order().is_some() => Some("STAG"),
        _ => None,
    }
}

pub fn enabled() -> bool { route().is_some() }

// A revoked/expired native grant must never drop into a simulated HTTP call.
pub(super) fn secure() -> bool { !cfg!(feature="lab") || route()==Some("SIMULATOR_TLS") }

pub(super) use https::pin as authority_pin;
pub(super) fn order_allowed(target: Target, kind: &str, order: &str) -> bool {
    permitted(target.company) && matches!(target.environment, Environment::Sandbox)
        && match route() {
            Some("STAG") => permit::matches_kind(kind) && approved_order().as_deref()==Some(order),
            Some("SIMULATOR_TLS") => lab_order(kind,order),
            _ => false,
        }
}

fn lab_order(kind: &str, order: &str) -> bool {
    let prefix = match kind {
        "INVOICE" => "sim-cobros-",
        "TICKET" => "sim-te-",
        "RECEIVER_MESSAGE" => "sim-mr-",
        "CREDIT_NOTE" => "sim-nc-",
        "DEBIT_NOTE" => "sim-nd-",
        _ => return false,
    };
    order.strip_prefix(prefix).is_some_and(|id| Uuid::parse_str(id).is_ok_and(|v| !v.is_nil() && v.to_string()==id))
}

// Caja may create and sign in the TLS simulator. It never inherits the
// submission allow-list of consolidated invoices (including after restart).
pub(super) fn cash_preparation(target: Target, kind: &str, order: &str) -> bool {
    route() == Some("SIMULATOR_TLS") && permitted(target.company)
        && matches!(target.environment, Environment::Sandbox)
        && kind == "INVOICE" && cash_key(order)
}

fn cash_key(order: &str) -> bool {
    order.strip_prefix("cash-sale-").is_some_and(|key|
        Uuid::parse_str(key).is_ok_and(|id| !id.is_nil() && key == id.to_string()))
}

#[test]
fn cash_is_never_a_delivery_order() {
    let key = format!("cash-sale-{}",Uuid::new_v4());
    assert!(cash_key(&key));
    assert!(!cash_key("cash-sale-"));
    assert!(!cash_key(&format!("cash-sale-{}",Uuid::nil())));
    for kind in ["INVOICE","TICKET","CREDIT_NOTE","DEBIT_NOTE","RECEIVER_MESSAGE"] {
        assert!(!lab_order(kind,&key));
    }
}

#[test]
fn simulator_order_is_typed() {
    let id=Uuid::new_v4();
    for (ty, prefix) in [("INVOICE","sim-cobros-"),("TICKET","sim-te-"),("RECEIVER_MESSAGE","sim-mr-"),("CREDIT_NOTE","sim-nc-"),("DEBIT_NOTE","sim-nd-")] {
        let key=format!("{prefix}{id}");
        for candidate in ["INVOICE","TICKET","RECEIVER_MESSAGE","CREDIT_NOTE","DEBIT_NOTE","UNSUPPORTED"] {
            assert_eq!(lab_order(candidate,&key),ty==candidate);
        }
        assert!(!lab_order(ty,prefix));
        assert!(!lab_order(ty,&format!("{key}0")));
    }
}

pub(super) fn permitted(company: Uuid) -> bool {
    // Only absence disables the optional protection. Reject malformed values,
    // including non-UTF-8, and compare identities instead of UUID spellings.
    enabled() && !company.is_nil()
        && env::var("BILLING_STAG_ALLOWED_COMPANY_ID").is_ok_and(|v| v == company.to_string())
        && match env::var("DEMO_STAG_PROTECTED_COMPANY_ID") {
            Err(env::VarError::NotPresent) => true,
            Err(env::VarError::NotUnicode(_)) => false,
            Ok(raw) => Uuid::parse_str(&raw).is_ok_and(|id| !id.is_nil() && id != company),
        }
}

fn single() -> bool {
    secure() || env::var("SPEC10_SINGLE_STAG_POST").as_deref() != Ok("false")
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
    if secure() {
        let peer=route().ok_or_else(blocked)?;
        p["transport"] = json!(peer);
        if peer=="STAG" { p["authorizationSha256"] = json!(permit::fingerprint().ok_or_else(blocked)?); }
    }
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
        "TICKET" => Kind::Ticket,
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
    let (signed,fingerprint)=signed_evidence(db,doc,submitting).await?;
    if let Some(fp)=fingerprint {
        EnvironmentSecrets.signing_material(doc.target, &fp).ok_or_else(blocked)?;
    }
    Ok(signed)
}

async fn signed_evidence(
    db:&mut PgConnection, doc:Document, submitting:bool,
) -> Result<(signing::Signed,Option<String>)> {
    if doc.preparation_status(db, submitting).await? != "READY_TO_SUBMIT" {
        return Err(blocked());
    }
    let signed = doc
        .existing(db)
        .await?
        .ok_or_else(|| bad("SIGNED_XML_ARTIFACT_REQUIRED"))?;
    permit::signature(db,doc.id,&signed,false).await?;
    if submitting {
        let fp:Option<String>=lab_probe!("signed.active_cert",fetch_optional, sqlx::query_scalar("SELECT fingerprint_sha256 FROM fiscal_signing_certificates
         WHERE id=$1 AND company_id=$2 AND tenant_id=$3 AND environment='SANDBOX'
         AND status='ACTIVE' AND replaced_by_id IS NULL AND valid_from <= timezone('UTC',clock_timestamp())
         AND active_from <= timezone('UTC',clock_timestamp()) AND valid_to>timezone('UTC',clock_timestamp())
         AND extracted_identity_number=(SELECT identification_number FROM companies WHERE id=$2 AND status='ACTIVE')")
            .bind(signed.certificate).bind(doc.target.company).bind(doc.tenant).fetch_optional(db).await)?.flatten();
        return Ok((signed,Some(fp.ok_or_else(blocked)?)));
    }
    Ok((signed,None))
}

async fn credentials(db: &mut PgConnection, doc: Document) -> Result<String> {
    credentials_with(db,doc,&EnvironmentSecrets).await
}

async fn credentials_with(
    db:&mut PgConnection, doc:Document, provider:&impl access::SecretProvider,
) -> Result<String> {
    let reference: Option<String> = lab_probe!("submit.connection",fetch_optional, sqlx::query_scalar(
        "SELECT secret_reference FROM hacienda_connections
        WHERE tenant_id=$1 AND company_id=$2 AND environment='SANDBOX' AND status='CONNECTED'",
    )
    .bind(doc.tenant)
    .bind(doc.target.company)
    .fetch_optional(db)
    .await)?;
    if !access::connection_available(doc.target, reference.as_deref(), provider) {
        return Err(conflict("HACIENDA_CONNECTION_NOT_CONNECTED"));
    }
    reference.ok_or_else(blocked)
}
