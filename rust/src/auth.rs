use super::error;
use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::{
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use sqlx::PgPool;
use std::time::Duration;
use tokio::{
    sync::{Semaphore, SemaphorePermit},
    time::timeout,
};
use uuid::Uuid;

// Limit concurrent memory-hard verifications independently of the SQL pool.
static HASH_SLOTS: Semaphore = Semaphore::const_new(2);
const HASH_WAIT: Duration = Duration::from_millis(1500);

async fn hash_slot() -> Option<SemaphorePermit<'static>> {
    timeout(HASH_WAIT, HASH_SLOTS.acquire()).await.ok()?.ok()
}

pub struct Key {
    pub(crate) id: Uuid,
    pub(crate) hash: String,
}

impl Key {
    pub async fn document(
        &self,
        pool: &PgPool,
        document_id: Uuid,
    ) -> Result<Option<(String, Option<Value>)>, sqlx::Error> {
        sqlx::query_as(include_str!("document.sql"))
            .bind(document_id)
            .bind(self.id)
            .bind(&self.hash)
            .fetch_optional(pool)
            .await
    }
}

pub struct Failure {
    status: StatusCode,
    pub(crate) code: &'static str,
    message: &'static str,
}

impl Failure {
    pub fn status(&self) -> StatusCode {
        self.status
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        error(self.status, self.code, self.message, None)
    }
}

fn unauthorized(code: &'static str, message: &'static str) -> Failure {
    Failure {
        status: StatusCode::UNAUTHORIZED,
        code,
        message,
    }
}

pub fn invalid() -> Failure {
    unauthorized("API_KEY_INVALID", "The API key provided is invalid.")
}

fn prefix(raw: &str) -> Option<&str> {
    let mut parts = raw.split('_');
    let (kind, _, prefix, secret) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    (kind == "bk" && !prefix.is_empty() && !secret.is_empty() && parts.next().is_none())
        .then_some(prefix)
}

pub async fn authenticate(headers: &HeaderMap, pool: &PgPool) -> Result<Key, Failure> {
    Ok(authenticate_request(headers, pool).await?.key)
}

// Single-use proof tied to the request header's lifetime. It carries no secret
// from the header and confers no grant. A worker's Key cannot construct one.
pub(crate) struct VerifiedRequest<'a> {
    pub(crate) key: Key,
    prefix: &'a str,
    tenant: Uuid,
    environment: String,
    profile: Option<String>,
}

pub(crate) type LockedKey = (Uuid, String, String, Uuid, String, Option<String>, bool, bool);

impl VerifiedRequest<'_> {
    pub(crate) fn recheck(&self, row: &LockedKey) -> Result<(), Failure> {
        let (id, prefix, hash, tenant, environment, profile, revoked, expired) = row;
        if self.key.id != *id || self.prefix != prefix || self.tenant != *tenant {
            return Err(invalid());
        }
        active(*revoked, *expired)?;
        if &self.key.hash != hash || &self.environment != environment {
            return Err(invalid());
        }
        if &self.profile != profile {
            return Err(forbidden_profile());
        }
        Ok(())
    }
}

fn active(revoked: bool, expired: bool) -> Result<(), Failure> {
    if revoked {
        return Err(unauthorized(
            "API_KEY_REVOKED",
            "The API key has been revoked.",
        ));
    }
    if expired {
        return Err(unauthorized("API_KEY_EXPIRED", "The API key has expired."));
    }
    Ok(())
}

fn forbidden_profile() -> Failure {
    Failure {
        status: StatusCode::FORBIDDEN,
        code: "INTEGRATION_PROFILE_NOT_AUTHORIZED",
        message: "Forbidden Exception",
    }
}

pub(crate) async fn authenticate_request<'a>(
    headers: &'a HeaderMap,
    pool: &PgPool,
) -> Result<VerifiedRequest<'a>, Failure> {
    let request = verify_header(headers, pool).await?;
    if request.profile.as_deref() == Some("billing-consumer-v2") {
        return Err(forbidden_profile());
    }
    Ok(request)
}

// Keep the header grammar, bounded Argon2 check and revocation checks shared.
// Only the two typed consumers below/above can classify the result.
async fn verify_header<'a>(
    headers: &'a HeaderMap,
    pool: &PgPool,
) -> Result<VerifiedRequest<'a>, Failure> {
lab_span!("m2m");
    let mut keys = headers.get_all("x-api-key").iter();
    let Some(raw) = keys.next().filter(|s| !s.is_empty()) else {
        return Err(unauthorized("UNAUTHORIZED", "Missing X-API-Key header."));
    };
    if keys.next().is_some() {
        return Err(invalid());
    }
    let raw = raw.to_str().map_err(|_| invalid())?;
    let prefix = prefix(raw).ok_or_else(invalid)?;
    let unavailable = || Failure {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "SERVICE_UNAVAILABLE",
        message: "Service unavailable.",
    };
    let (id, hash, revoked, expired, tenant, environment, profile) =
        lab_probe!("pool.key",fetch_optional, sqlx::query_as::<_, (Uuid, String, bool, bool, Uuid, String, Option<String>)>(
        "SELECT id, key_hash, status = 'REVOKED' OR revoked_at IS NOT NULL,
         status = 'EXPIRED' OR coalesce(expires_at <= clock_timestamp(), false),
         tenant_id, environment::text, integration_profile
         FROM api_keys WHERE key_prefix = $1",
    )
    .bind(prefix)
    .fetch_optional(pool)
    .await)
    .map_err(|_| unauthorized("UNAUTHORIZED", "API key authentication failed."))?
    .ok_or_else(invalid)?;
    active(revoked, expired)?;
    // No database connection is held while queued. The blocking task owns the
    // permit until verification actually ends, even if the client disconnects.
    #[cfg(feature="lab-multi")]
    let _permit_probe=crate::activation::enter("m2m.permit");
    let slot = hash_slot().await.ok_or_else(unavailable)?;
    #[cfg(feature="lab-multi")]
    drop(_permit_probe);
    let raw = raw.to_owned();
    #[cfg(feature="lab-multi")]
    let (task_span,marker)=(crate::activation::enter("argon2.blocking"),crate::activation::Blocking::new());
    #[cfg(feature="lab-multi")]
    let started=marker.clone();
    let hash = tokio::task::spawn_blocking(move || {
        #[cfg(feature="lab-multi")]
        started.arrived();
        let _slot = slot;
        let phc = PasswordHash::new(&hash).ok()?;
        Argon2::default()
            .verify_password(raw.as_bytes(), &phc)
            .ok()?;
        Some(hash)
    })
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(invalid)?;
    #[cfg(feature="lab-multi")]
    marker.began(task_span,"argon2.wait");
    Ok(VerifiedRequest { key: Key { id, hash }, prefix, tenant, environment, profile })
}

// Not a Key or an authorization. No conversion to the normal request proof.
#[cfg(all(feature="lab",feature="lab-multi"))]
pub(crate) struct InvoiceApplicant<'a>(VerifiedRequest<'a>);

// The existing prepare route has no company in the URL. Classify once,
// without ever exposing a v2 identity as a legacy VerifiedRequest.
#[cfg(all(feature="lab",feature="lab-multi"))]
pub(crate) enum Preparation<'a> {
    Legacy(VerifiedRequest<'a>),
    Invoice(InvoiceApplicant<'a>),
}

#[cfg(all(feature="lab",feature="lab-multi"))]
pub(crate) async fn preparation<'a>(
    headers: &'a HeaderMap, pool: &PgPool,
) -> Result<Preparation<'a>,Failure> {
    let proof = verify_header(headers,pool).await?;
    if proof.profile.as_deref() == Some("billing-consumer-v2") {
        InvoiceApplicant::from_proof(proof).map(Preparation::Invoice)
    } else {
        Ok(Preparation::Legacy(proof))
    }
}

#[cfg(all(feature="lab",feature="lab-multi"))]
impl<'a> InvoiceApplicant<'a> {
    pub(crate) async fn verify(headers: &'a HeaderMap, pool: &PgPool) -> Result<Self, Failure> {
        if !crate::access::invoice_lab::enabled() { return Err(forbidden_profile()); }
        Self::from_proof(verify_header(headers, pool).await?)
    }

    fn from_proof(proof: VerifiedRequest<'a>) -> Result<Self,Failure> {
        if !crate::access::invoice_lab::enabled() || proof.environment != "TEST"
            || proof.profile.as_deref() != Some("billing-consumer-v2") {
            return Err(forbidden_profile());
        }
        Ok(Self(proof))
    }

    pub(crate) fn id(&self) -> Uuid { self.0.key.id }

    pub(crate) fn recheck(&self, locked: &LockedKey) -> Result<(), Failure> {
        self.0.recheck(locked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_rechecks_the_locked_identity_and_credential() {
        let id = Uuid::from_u128(1);
        let tenant = Uuid::from_u128(2);
        let proof = VerifiedRequest {
            key: Key { id, hash: "synthetic-version".into() },
            prefix: "synthetic",
            tenant,
            environment: "TEST".into(),
            profile: None,
        };
        let row: LockedKey = (
            id, "synthetic".into(), "synthetic-version".into(), tenant,
            "TEST".into(), None, false, false,
        );
        assert!(proof.recheck(&row).is_ok());
        let reject = |mutated: LockedKey, status: u16, code: &str| {
            let err = proof.recheck(&mutated).unwrap_err();
            assert_eq!(err.status().as_u16(), status);
            assert_eq!(err.code, code);
        };
        for index in 0..5 {
            let mut changed = row.clone();
            match index {
                0 => changed.0 = Uuid::from_u128(3),
                1 => changed.1 = "rotated".into(),
                2 => changed.2 = "changed-version".into(),
                3 => changed.3 = Uuid::from_u128(4),
                _ => changed.4 = "LIVE".into(),
            }
            reject(changed, 401, "API_KEY_INVALID");
        }
        let mut changed = row.clone();
        changed.5 = Some("billing-consumer-v2".into());
        reject(changed, 403, "INTEGRATION_PROFILE_NOT_AUTHORIZED");
        let mut revoked = row.clone();
        revoked.6 = true;
        reject(revoked, 401, "API_KEY_REVOKED");
        let mut expired = row;
        expired.7 = true;
        reject(expired, 401, "API_KEY_EXPIRED");
    }

    #[tokio::test]
    async fn third_verification_waits_for_a_slot_and_times_out_if_busy() {
        let first = hash_slot().await.unwrap();
        let second = hash_slot().await.unwrap();
        assert_eq!(HASH_SLOTS.available_permits(), 0);
        let waiting = tokio::spawn(hash_slot());
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        drop(first);
        let third = waiting.await.unwrap().unwrap();
        assert_eq!(HASH_SLOTS.available_permits(), 0);
        assert!(hash_slot().await.is_none());
        drop((second, third));
        assert_eq!(HASH_SLOTS.available_permits(), 2);
    }

    #[test]
    fn match_reference_key_shape() {
        assert_eq!(prefix("bk_test_abcd_123"), Some("abcd"));
        for invalid in [
            "",
            "bk",
            "bk_test__1",
            "bk_test_a_",
            "bad_test_a_1",
            "bk_test_a_1_more",
        ] {
            assert!(prefix(invalid).is_none());
        }
    }

    #[tokio::test]
    async fn reject_missing_or_ambiguous_before_database_access() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgresql://127.0.0.1:1/unused")
            .unwrap();
        let mut headers = HeaderMap::new();
        for _ in 0..2 {
            assert_eq!(
                authenticate(&headers, &pool).await.err().unwrap().status(),
                StatusCode::UNAUTHORIZED
            );
            headers.append("x-api-key", "bk_test_abcd_123".parse().unwrap());
            headers.append("x-api-key", "bk_test_abcd_456".parse().unwrap());
        }
    }
}
