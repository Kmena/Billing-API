//! Explicit instructions for the isolated connector. Legacy STAG notes
//! have no adjustment field and continue through their original gate.
use super::*;
use sha2::{Digest, Sha256};
use signing::Document;
use xml::Kind;

fn blocked() -> Denied {
    Denied::new(403, "FISCAL_ISSUANCE_BLOCKED")
}

pub(super) fn enabled(target: Target) -> Result<()> {
    if matches!(target.environment, Environment::Sandbox)
        && delivery::permitted(target.company)
        && (delivery::route()==Some("STAG") ||
            (delivery::simulation() && std::env::var("BILLING_SIMULATED_ADJUSTMENTS").as_deref() == Ok("true")))
    {
        Ok(())
    } else {
        Err(blocked())
    }
}

pub(super) fn kind(op: Operation<'_>) -> Result<Kind> {
    match op {
        Operation::CreditNote => Ok(Kind::CreditNote),
        Operation::DebitNote => Ok(Kind::DebitNote),
        _ => Err(blocked()),
    }
}

// Unicode 17.0, DerivedCoreProperties.txt, Default_Ignorable_Code_Point.
// Only the lower bound ignores these characters. Neither the persisted
// description nor its request fingerprint is derived from this projection.
fn ignorable(c: char) -> bool {
    matches!(c as u32,
        0x00ad | 0x034f | 0x061c | 0x115f..=0x1160 | 0x17b4..=0x17b5 |
        0x180b..=0x180f | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x206f |
        0x3164 | 0xfe00..=0xfe0f | 0xfeff | 0xffa0 | 0xfff0..=0xfff8 |
        0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0000..=0xe0fff)
}

/// The supported adjustments contain ordinary sale lines. The financial
/// note codes (09, 10) and a subsequent exemption (12) require a different
/// contract. Never infer either from a reason or a monetary correction.
pub(super) fn reference(code: &str, other: Option<&Value>, reason: &str) -> bool {
    if reason.trim().encode_utf16().count() < 3 || reason.encode_utf16().count() > 180 {
        return false;
    }
    match (code, other) {
        ("01" | "02" | "04" | "05" | "06" | "07" | "08", None) => true,
        ("99", Some(Value::String(detail))) => {
            if detail.chars().count() > 100 {
                return false;
            }
            let visible: String = detail.chars().filter(|c| !ignorable(*c)).collect();
            visible.trim().chars().count() >= 5
        }
        _ => false,
    }
}

// TipoTransaccion belongs to the original invoice, not the note schema.
fn comparable(mut line: Value) -> Result<Value> {
    let fields = line
        .as_object_mut()
        .ok_or_else(|| bad("INVALID_FISCAL_FIELDS"))?;
    fields.remove("transactionType");
    for name in [
        "quantity",
        "unitPrice",
        "discountAmount",
        "taxAmount",
        "taxRate",
    ] {
        if let Some(value) = fields.get_mut(name) {
            *value = json!(payload::amount(payload::units(value)?));
        }
    }
    Ok(line)
}

// Only cancellation can use 01. Ordinary amount corrections use 02.
// Keep the other explicitly supported reasons under their own shape checks.
fn compatible(mode: &str, reason: &str) -> bool {
    match reason {
        "01" => mode == "TOTAL",
        "02" => matches!(mode, "PARTIAL" | "INCREASE"),
        _ => true,
    }
}

pub(super) fn lines(
    op: Operation<'_>,
    order: &Value,
    original: &Value,
    issuing: bool,
) -> Result<()> {
    let mode = text(order, "adjustment")?;
    require(
        matches!(
            (op, mode),
            (Operation::CreditNote, "TOTAL" | "PARTIAL") | (Operation::DebitNote, "INCREASE")
        ),
        "INVALID_ADJUSTMENT",
    )?;
    if issuing {
        require(compatible(mode, text(order, "referenceCode")?), "CORRECTION_REFERENCE_INVALID")?;
    }
    let sums = payload::calculate(&order["lines"], false, false)?;
    let source = original["lines"]
        .as_array()
        .ok_or_else(|| bad("INVALID_CORRECTION_SOURCE"))?;
    require(sums.total() > 0, "INVALID_ADJUSTMENT_AMOUNT")?;
    let mut numbers = std::collections::HashSet::new();
    for line in &sums.lines {
        let fields = line.fields;
        require(
            numbers.insert(fields["lineNumber"].as_u64())
                && payload::units(&fields["quantity"])? > 0,
            "INVALID_ADJUSTMENT_LINE",
        )?;
        // Match all three fields on a single original line. A historical
        // debit already sent before this rule must still be queryable.
        if mode == "PARTIAL" || (mode == "INCREASE" && issuing) {
            require(
                source.iter().any(|item| {
                    ["lineNumber", "cabysCode", "unitMeasure"]
                        .iter()
                        .all(|key| item[*key] == fields[*key])
                }),
                "INVALID_ADJUSTMENT_LINE",
            )?;
        }
    }
    if mode == "TOTAL" {
        require(
            source.len() == sums.lines.len() && sums.totals() == original["totals"],
            "TOTAL_CREDIT_MISMATCH",
        )?;
        for (a, b) in source.iter().zip(&sums.lines) {
            require(
                comparable(a.clone())? == comparable(b.fields.clone())?,
                "TOTAL_CREDIT_MISMATCH",
            )?;
        }
    }
    Ok(())
}

pub(super) fn fingerprint(doc: &Value, kind: Kind) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(xml::sale(doc, kind)?)))
}

pub(super) async fn source(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    id: Uuid,
    invoice: &Value,
) -> Result<()> {
    let invalid = || conflict("CORRECTION_SOURCE_XML_UNVERIFIED");
    let doc = Document {
        tenant: scope.tenant,
        target: scope.target,
        id,
        kind: Kind::Invoice,
    };
    let signed = doc.existing(db).await?.ok_or_else(invalid)?;
    let expected = fingerprint(invoice, Kind::Invoice).map_err(|_| invalid())?;
    sqlx::query(include_str!("accepted.sql"))
        .bind(id)
        .bind(scope.tenant)
        .bind(scope.company())
        .bind(expected)
        .bind(signed.digest)
        .bind(signed.certificate)
        .fetch_optional(db)
        .await?
        .ok_or_else(invalid)?;
    Ok(())
}

pub(super) fn instruction(id: Uuid, note: &Value) -> Value {
    let reference = &note["referenceSnapshot"];
    let mut order = json!({"sourceDocumentId":id.to_string(),"referenceReason":reference["reason"],"referenceCode":reference["code"],
        "adjustment":reference["adjustment"],"lines":note["lines"]});
    if let Some(other) = reference.get("codeOther") {
        order["referenceCodeOther"] = other.clone();
    }
    order
}

/// Recheck the original, instruction and signed snapshot before preparation,
/// admission and each worker attempt. A query never issues a new credit.
pub(super) async fn verify(db: &mut PgConnection, doc: Document, issuing: bool) -> Result<()> {
    enabled(doc.target)?;
    let op = doc.kind.operation("");
    let row = sqlx::query(include_str!("adjustment.sql"))
        .bind(doc.id)
        .bind(doc.tenant)
        .bind(doc.target.company)
        .bind(op.policy().2)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(blocked)?;
    let scope = Scope {
        tenant: doc.tenant,
        target: doc.target,
        op,
        actor: row.try_get("api_key_id")?,
        correlation: row.try_get("correlation_id")?,
    };
    let id = row.try_get("source_document_id")?;
    let invoice = document::fetch(db, &scope, id, "INVOICE").await?;
    source(db, &scope, id, &invoice).await?;
    // Only a consultation (including a token renewal for that consultation)
    // may use the transmitted identity independently of the current amounts.
    if !issuing && doc.kind == Kind::CreditNote {
        return credit_limit::signed(db, doc, None).await;
    }
    let note = document::fetch(db, &scope, doc.id, scope.kind()).await?;
    let order = instruction(id, &note);
    if payload::request(&scope, &order) != row.try_get::<String, _>("request_hash")? {
        return Err(blocked());
    }
    lines(op, &order, &invoice, issuing)?;
    if !reference(
        text(&order, "referenceCode")?,
        order.get("referenceCodeOther"),
        text(&order, "referenceReason")?,
    ) {
        if issuing {
            return Err(blocked());
        }
        // An already transmitted historical debit may lack the detail.
        // Consult its verified submission without completing or re-signing it.
        return credit_limit::signed(db, doc, None).await;
    }
    if issuing && doc.kind == Kind::CreditNote {
        credit_limit::check(db, doc.tenant, doc.target, &invoice, 0).await?;
    }
    if let Some(expected) = row.try_get::<Option<String>, _>("unsigned_xml_sha256")?
        && fingerprint(&note, doc.kind)? != expected
    {
        return Err(blocked());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cl02_match_reason_to_correction_before_reserving() {
        for (op, mode, reason) in [
            (Operation::CreditNote, "TOTAL", "01"),
            (Operation::CreditNote, "PARTIAL", "02"),
            (Operation::DebitNote, "INCREASE", "02"),
        ] {
            assert!(compatible(mode, reason));
            let wrong = if reason == "01" { "02" } else { "01" };
            let order = json!({"adjustment":mode, "referenceCode":wrong});
            assert_eq!(lines(op, &order, &Value::Null, true).unwrap_err().code, "CORRECTION_REFERENCE_INVALID");
        }
    }

    #[test]
    fn an_unmatched_historical_debit_can_only_be_queried() {
        let invoice =
            json!({"lines":[{"lineNumber":1,"cabysCode":"8313100000100","unitMeasure":"Unid"}]});
        let note = json!({"lines":[{"lineNumber":1,"cabysCode":"0313100000100","unitMeasure":"Unid",
            "description":"Ajuste","quantity":"1","unitPrice":"400","taxCode":"01","taxRateCode":"08",
            "taxRate":"13","taxAmount":"52"}],"referenceSnapshot":{"adjustment":"INCREASE","code":"02","reason":"Ajuste"}});
        let order = instruction(Uuid::new_v4(), &note);
        let error = lines(Operation::DebitNote, &order, &invoice, true).unwrap_err();
        assert_eq!(error.code, "INVALID_ADJUSTMENT_LINE");
        lines(Operation::DebitNote, &order, &invoice, false).unwrap();
    }

    #[test]
    fn other_reference_counts_useful_characters_without_changing_the_input() {
        let valid = |s: &str| reference("99", Some(&json!(s)), "Motivo válido");
        for mark in [
            '\u{200b}',
            '\u{200c}',
            '\u{200d}',
            '\u{2060}',
            '\u{feff}',
            '\u{ad}',
            '\u{fe0f}',
            '\u{e0100}',
        ] {
            assert!(!valid(&mark.to_string().repeat(5)));
            assert!(!valid(&format!("{mark}   a{mark}bcd \u{a0}{mark}")));
            assert!(valid(&format!("東京{mark}大阪市")));
        }
        assert!(valid(&format!("abcde{}", "\u{2060}".repeat(95))));
        assert!(!valid(&format!("abcde{}", "\u{2060}".repeat(96))));
    }
}
