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
    let mut keys = headers.get_all("x-api-key").iter();
    let Some(raw) = keys.next().filter(|s| !s.is_empty()) else {
        return Err(unauthorized("UNAUTHORIZED", "Missing X-API-Key header."));
    };
    if keys.next().is_some() {
        return Err(invalid());
    }
    let raw = raw.to_str().map_err(|_| invalid())?.to_owned();
    let unavailable = || Failure {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "SERVICE_UNAVAILABLE",
        message: "Service unavailable.",
    };
    let (id, hash, revoked, expired, v2) = sqlx::query_as::<_, (Uuid, String, bool, bool, bool)>(
        "SELECT id, key_hash, status = 'REVOKED' OR revoked_at IS NOT NULL,
         status = 'EXPIRED' OR coalesce(expires_at <= clock_timestamp(), false),
         coalesce(integration_profile = 'billing-consumer-v2', false)
         FROM api_keys WHERE key_prefix = $1",
    )
    .bind(prefix(&raw).ok_or_else(invalid)?)
    .fetch_optional(pool)
    .await
    .map_err(|_| unauthorized("UNAUTHORIZED", "API key authentication failed."))?
    .ok_or_else(invalid)?;
    if revoked {
        return Err(unauthorized(
            "API_KEY_REVOKED",
            "The API key has been revoked.",
        ));
    }
    if expired {
        return Err(unauthorized("API_KEY_EXPIRED", "The API key has expired."));
    }
    // No database connection is held while queued. The blocking task owns the
    // permit until verification actually ends, even if the client disconnects.
    let slot = hash_slot().await.ok_or_else(unavailable)?;
    let hash = tokio::task::spawn_blocking(move || {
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
    if v2 {
        return Err(Failure {
            status: StatusCode::FORBIDDEN,
            code: "INTEGRATION_PROFILE_NOT_AUTHORIZED",
            message: "Forbidden Exception",
        });
    }
    Ok(Key { id, hash })
}

#[cfg(test)]
mod tests {
    use super::*;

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
