use super::{Event, Target};
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};
use uuid::Uuid;

pub enum SecretKind {
    Hacienda,
    Certificate,
    Pin,
}

/// Equivalent to the read side of the provisioner's SecretProvider.
/// The authorization layer never receives any secret value.
pub trait SecretProvider {
    fn available(&self, kind: SecretKind, reference: &str) -> bool;
}

pub struct EnvironmentSecrets;

impl EnvironmentSecrets {
    pub(crate) fn signing_material(&self, target: Target, fp: &str) -> Option<(String, String)> {
        let base = format!(
            "fiscal-certs/{}/{}",
            target.company,
            target.environment.name().to_ascii_lowercase()
        );
        let cert = format!("{base}/cert-{fp}");
        let pin = format!("{base}/pin-{fp}");
        if !signing_available(target, Some(fp), Some(&cert), Some(&pin), self) {
            return None;
        }
        let data: Value = serde_json::from_str(&std::env::var(cert).ok()?).ok()?;
        Some((
            data["pkcs12Base64"].as_str()?.to_owned(),
            std::env::var(pin).ok()?,
        ))
    }
}

impl SecretProvider for EnvironmentSecrets {
    fn available(&self, kind: SecretKind, reference: &str) -> bool {
        let Ok(value) = std::env::var(reference) else {
            return false;
        };
        if matches!(kind, SecretKind::Pin) {
            return !value.trim().is_empty();
        }
        let Ok(secret) = serde_json::from_str::<Value>(&value) else {
            return false;
        };
        let present = |name: &str| secret[name].as_str().is_some_and(|s| !s.trim().is_empty());
        match kind {
            SecretKind::Hacienda => present("username") && present("password"),
            SecretKind::Certificate => present("pkcs12Base64"),
            SecretKind::Pin => unreachable!(),
        }
    }
}

pub(crate) fn connection_available(
    target: Target,
    reference: Option<&str>,
    secrets: &impl SecretProvider,
) -> bool {
    let Some(reference) = reference else {
        return false;
    };
    // Both original and rotated v1 references are scoped to company and environment.
    let base = format!(
        "hacienda-conn/{}/{}",
        target.company,
        target.environment.name()
    );
    let valid = reference == base
        || reference
            .strip_prefix(&base)
            .and_then(|s| s.strip_prefix('/'))
            .is_some_and(|suffix| Uuid::parse_str(suffix).is_ok());
    valid && secrets.available(SecretKind::Hacienda, reference)
}

fn signing_available(
    target: Target,
    fingerprint: Option<&str>,
    cert: Option<&str>,
    pin: Option<&str>,
    secrets: &impl SecretProvider,
) -> bool {
    let (Some(fp), Some(cert), Some(pin)) = (fingerprint, cert, pin) else {
        return false;
    };
    let base = format!(
        "fiscal-certs/{}/{}",
        target.company,
        target.environment.name().to_ascii_lowercase()
    );
    fp.len() == 64
        && fp.bytes().all(|b| b.is_ascii_hexdigit())
        && cert == format!("{base}/cert-{fp}")
        && pin == format!("{base}/pin-{fp}")
        && secrets.available(SecretKind::Certificate, cert)
        && secrets.available(SecretKind::Pin, pin)
}

pub(super) async fn inspect(
    db: &mut PgConnection,
    tenant: Uuid,
    target: Target,
    series: &str,
    table: &'static str,
    secrets: &impl SecretProvider,
    event: &mut Event,
) -> Result<Value, sqlx::Error> {
    let sql = include_str!("readiness.sql").replace("{sequence_table}", table);
    let row = sqlx::query(&sql)
        .bind(target.company)
        .bind(tenant)
        .bind(target.environment.name())
        .bind(series)
        .fetch_one(db)
        .await?;
    let mut reasons: Vec<String> = row.try_get("blockers")?;
    let certificate: Option<Uuid> = row.try_get("certificate_id")?;
    if !connection_available(target, row.try_get("credentials")?, secrets) {
        reasons.push("HACIENDA_CREDENTIALS_MISSING".into());
    }
    if certificate.is_some()
        && !signing_available(
            target,
            row.try_get("fingerprint_sha256")?,
            row.try_get("certificate_secret_reference")?,
            row.try_get("password_secret_reference")?,
            secrets,
        )
    {
        reasons.push("FISCAL_SIGNING_CERTIFICATE_SECRET_UNAVAILABLE".into());
    }
    event.settings = json!({
        "certificateId": certificate.map(|id| id.to_string()),
        "connectionId": row.try_get::<Option<Uuid>,_>("connection_id")?.map(|id| id.to_string()),
        "connectionVersion": row.try_get::<Option<&str>,_>("connection_version")?,
    });
    Ok(json!({
        "companyId": target.company.to_string(), "environment": target.environment.name(),
        "checkedAt": row.try_get::<&str,_>("checked_at")?, "readyToIssue": reasons.is_empty(),
        "reasonCodes": reasons, "warnings": row.try_get::<Vec<String>,_>("warnings")?,
    }))
}
