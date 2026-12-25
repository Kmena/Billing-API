//! Age is an issuance constraint. Queries and historical XML fingerprinting
//! retain the original invoice instant, independent of today's date.
use super::*;
use chrono::{DateTime, FixedOffset, Months, Utc};
use signing::Document;
use xml::Kind;

// The isolated integration process may freeze the fiscal instant only.
// Operational clocks for certificates, leases and attempts remain live.
pub(super) fn now(_target: Target) -> Result<DateTime<Utc>> {
    #[cfg(feature = "lab")]
    if let Some(instant) = std::env::var_os("QX_TEST_FISCAL_INSTANT") {
        adjustment::enabled(_target)?;
        let invalid = || bad("INVALID_FISCAL_TEST_CLOCK");
        let db = std::env::var("QX_TEST_DB").map_err(|_| invalid())?;
        if std::env::var("QX_DELIVERY").as_deref() != Ok("true")
            || db.is_empty()
            || std::env::var("DATABASE_URL").as_deref() != Ok(db.as_str())
        {
            return Err(invalid());
        }
        return instant
            .to_str()
            .and_then(|raw| raw.parse().ok())
            .ok_or_else(invalid);
    }
    Ok(Utc::now())
}

pub(super) fn check(issued: &str, current: DateTime<Utc>) -> Result<()> {
    let invalid = || conflict("CORRECTION_REFERENCE_INVALID");
    let original = DateTime::parse_from_rfc3339(issued).map_err(|_| invalid())?;
    let local = original.with_timezone(&FixedOffset::west_opt(6 * 3600).unwrap());
    // Calendar addition clamps 29 February to the last day of February.
    // Compare at the same millisecond precision as the persisted invoice.
    let anniversary = local
        .checked_add_months(Months::new(120))
        .ok_or_else(invalid)?;
    if current.timestamp_millis() > anniversary.timestamp_millis() {
        return Err(conflict("CORRECTION_REFERENCE_EXPIRED"));
    }
    Ok(())
}

impl Document {
    pub(in crate::emission) async fn check_reference_age(
        self,
        db: &mut PgConnection,
    ) -> Result<()> {
        if !matches!(self.kind, Kind::CreditNote | Kind::DebitNote) {
            return Ok(());
        }
        let issued:String=sqlx::query_scalar(r#"SELECT to_char(i.issue_date,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
            FROM fiscal_documents d JOIN fiscal_documents i ON i.id=d.source_fiscal_document_id
                AND i.company_id=d.company_id AND i.tenant_id=d.tenant_id AND i.environment=d.environment
                AND i.type='INVOICE' AND i.status='ACCEPTED' AND i.disposed_at IS NULL
                AND i.clave=d.reference_snapshot->>'clave'
                AND to_char(i.issue_date,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')=d.reference_snapshot->>'issueDate'
            WHERE d.id=$1 AND d.tenant_id=$2 AND d.company_id=$3 AND d.environment='SANDBOX'
                AND d.type::text=$4 FOR SHARE OF i"#)
            .bind(self.id).bind(self.tenant).bind(self.target.company).bind(self.kind.operation("").policy().2)
            .fetch_optional(db).await?.ok_or_else(||Denied::new(403,"FISCAL_ISSUANCE_BLOCKED"))?;
        check(&issued, now(self.target)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ten_calendar_years_at_local_time_are_inclusive() {
        for (source, last) in [
            ("2015-05-23T01:14:15.999Z", "2025-05-23T01:14:15.999Z"),
            // Still February 28th in Costa Rica, March 1st UTC at expiry.
            ("2016-02-29T05:59:59.123Z", "2026-03-01T05:59:59.123Z"),
            ("2016-02-29T19:15:00.456Z", "2026-02-28T19:15:00.456Z"),
        ] {
            let anniversary = last.parse::<DateTime<Utc>>().unwrap();
            check(source, anniversary).unwrap();
            let error =
                check(source, anniversary + chrono::TimeDelta::milliseconds(1)).unwrap_err();
            assert_eq!(error.code, "CORRECTION_REFERENCE_EXPIRED");
        }
    }
}
