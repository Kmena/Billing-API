//! Fiscal ceiling only. A credit reserves its entire gross-of-tax amount
//! at commit. A later acceptance does not create a second charge.
use super::*;
use signing::Document;
use xml::Kind;

fn inconsistent() -> Denied {
    conflict("CREDIT_NOTE_HISTORY_INCONSISTENT")
}

/// For an inquiry there is no proposed amount, but a linked submission
/// and its original verified XML must already exist.
pub(super) async fn signed(
    db: &mut PgConnection,
    doc: Document,
    expected: Option<&str>,
) -> Result<()> {
    let signed = doc
        .existing(db)
        .await
        .map_err(|_| inconsistent())?
        .ok_or_else(inconsistent)?;
    let xml = std::str::from_utf8(&signed.bytes).map_err(|_| inconsistent())?;
    if !access::invoice_xml_allowed(xml) {
        return Err(inconsistent());
    }
    let (key, digest): (String, String) = sqlx::query_as(include_str!("signed_note.sql"))
        .bind(doc.id)
        .bind(doc.tenant)
        .bind(doc.target.company)
        .bind(doc.kind.operation("").policy().2)
        .bind(signed.digest)
        .bind(signed.certificate)
        .bind(xml)
        .bind(expected)
        .fetch_optional(db)
        .await?
        .ok_or_else(inconsistent)?;
    signing::check_original(&key, &digest).map_err(|_| inconsistent())
}

// Only a verified response may increase the allowance or free a reservation.
async fn decision(
    db: &mut PgConnection,
    row: &sqlx::postgres::PgRow,
    accepted: bool,
) -> Result<()> {
    let artifact = row
        .try_get::<Option<Value>, _>("response")?
        .ok_or_else(inconsistent)?;
    let response = signing::stored_response(&artifact)?;
    let confirmed: bool = sqlx::query_scalar(include_str!("delivery/evidence.sql"))
        .bind(response)
        .bind(row.try_get::<&str, _>("clave")?)
        .bind(None::<&str>)
        .bind(if accepted { "1" } else { "3" })
        .fetch_one(db)
        .await?;
    if !confirmed {
        return Err(inconsistent());
    }
    Ok(())
}

/// Called after acquiring the invoice lock, using a fresh statement. During
/// preparation and submission the current document is already in the set.
pub(super) async fn check(
    db: &mut PgConnection,
    tenant: Uuid,
    target: Target,
    invoice: &Value,
    requested: i128,
) -> Result<()> {
    let id = uuid(text(invoice, "id")?)?;
    let mut remaining = payload::units(&invoice["totals"]["totalAmount"])?;
    let rows = sqlx::query(include_str!("credit_limit.sql"))
        .bind(id)
        .bind(tenant)
        .bind(target.company)
        .fetch_all(&mut *db)
        .await?;
    for row in rows {
        if !row.try_get::<bool, _>("consistent")? {
            return Err(inconsistent());
        }
        let kind = match row.try_get::<&str, _>("kind")? {
            "CREDIT_NOTE" => Kind::CreditNote,
            "DEBIT_NOTE" => Kind::DebitNote,
            _ => return Err(inconsistent()),
        };
        let snapshot: Value = row.try_get("snapshot")?;
        if snapshot["referenceSnapshot"].get("adjustment").is_some() {
            let order = adjustment::instruction(id, &snapshot);
            if payload::request_for(tenant, target, row.try_get("kind")?, &order)
                != row.try_get::<&str, _>("request_hash")?
            {
                return Err(inconsistent());
            }
        }
        // Re-render using the original sales serializer. This checks
        // consecutive, type, issuer, reference, line arithmetic and totals.
        let digest = adjustment::fingerprint(&snapshot, kind).map_err(|_| inconsistent())?;
        let amount =
            payload::units(&snapshot["totals"]["totalAmount"]).map_err(|_| inconsistent())?;
        let status = row.try_get::<&str, _>("status")?;
        if row
            .try_get::<Option<&str>, _>("original_digest")?
            .is_some_and(|hash| hash != digest)
        {
            return Err(inconsistent());
        }
        if row.try_get::<bool, _>("signature_required")? {
            let doc = Document {
                tenant,
                target,
                id: row.try_get("id")?,
                kind,
            };
            signed(db, doc, Some(&digest)).await?;
        }
        if matches!(status, "ACCEPTED" | "REJECTED") {
            decision(db, &row, status == "ACCEPTED").await?;
        }
        match (kind, status) {
            (Kind::CreditNote, "REJECTED" | "SUPERSEDED") => {}
            (Kind::CreditNote, _) => remaining -= amount,
            (Kind::DebitNote, "ACCEPTED") => remaining += amount,
            _ => {}
        }
    }
    if remaining < requested {
        return Err(conflict("CREDIT_NOTE_FISCAL_LIMIT_EXCEEDED"));
    }
    Ok(())
}
