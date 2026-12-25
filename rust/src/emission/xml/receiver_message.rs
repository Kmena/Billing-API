use super::*;

pub(super) async fn append(
    xml: &mut Xml,
    db: &mut PgConnection,
    doc: &Value,
    original: &str,
    company: Uuid,
    tenant: Uuid,
    kind: Kind,
) -> Result<(String, String)> {
    let mut order = doc["order"].clone();
    order.sort_all_objects();
    if payload::digest(&order) != doc["requestHash"]
        || order["decision"] != doc["decision"]
        || order["reason"] != doc["reason"]
    {
        return Err(conflict("RECEIVER_ORDER_MISMATCH"));
    }
    let acceptance = receiver::decode(&order, "invoiceAcceptanceXmlBase64")?;
    if !access::invoice_xml_allowed(original) || !access::invoice_xml_allowed(&acceptance) {
        return Err(Denied::new(422, "INVALID_INVOICE_EVIDENCE"));
    }
    // Use the same strict namespace-aware extraction as at reservation,
    // including the provider's ACCEPTED response and the buyer's identity.
    let row = sqlx::query(include_str!("../receiver.sql"))
        .bind(original)
        .bind(acceptance)
        .bind(company)
        .bind(tenant)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| Denied::new(422, "INVALID_INVOICE_EVIDENCE"))?;
    let key: &str = row.try_get("invoice_key")?;
    let seller: &str = row.try_get("seller")?;
    let buyer: &str = row.try_get("buyer")?;
    let total = units(&json!(row.try_get::<&str, _>("total")?))?;
    let tax = units(&json!(row.try_get::<&str, _>("tax")?))?;
    if key != doc["invoiceKey"] || total != units(&doc["total"])? || tax != units(&doc["tax"])? {
        return Err(conflict("RECEIVER_INVOICE_MISMATCH"));
    }
    require(
        (9..=12).contains(&seller.len()) && (9..=12).contains(&buyer.len()),
        "INVALID_INVOICE_EVIDENCE",
    )?;
    let sequence = text(doc, "sequence")?;
    let message = match kind {
        Kind::Accept => "1",
        Kind::Partial => "2",
        Kind::Reject => "3",
        _ => return Err(bad("INVALID_MR_FIELD")),
    };
    require(
        digits(sequence, 20) && &sequence[8..10] == kind.code(),
        "RECEIVER_SEQUENCE_MISMATCH",
    )?;
    xml.field("Clave", key);
    xml.field("NumeroCedulaEmisor", seller);
    xml.field("FechaEmisionDoc", &local_date(text(doc, "confirmed")?)?);
    xml.field("Mensaje", message);
    receiver::check_fields(&order)?;
    xml.optional("DetalleMensaje", &order["reason"]);
    if tax > 0 {
        xml.decimal("MontoTotalImpuesto", tax);
    }
    xml.optional("CodigoActividad", &order["activityCode"]);
    xml.optional("CondicionImpuesto", &order["taxCondition"]);
    receiver::check_amounts(&order, tax, total)?;
    for (field, tag) in [
        ("taxToCredit", "MontoTotalImpuestoAcreditar"),
        ("applicableExpense", "MontoTotalDeGastoAplicable"),
    ] {
        if let Some(value) = order.get(field) {
            let value = units(value)?;
            xml.decimal(tag, value);
        }
    }
    xml.decimal("TotalFactura", total);
    xml.field("NumeroCedulaReceptor", buyer);
    xml.field("NumeroConsecutivoReceptor", sequence);
    Ok((seller.to_owned(), row.try_get("seller_type")?))
}
