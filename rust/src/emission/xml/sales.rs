use super::*;
use payload::{Amounts, Line};
use std::borrow::Cow;

// v1 accepts codes as JSON numbers as well as strings. Convert only for
// the XML field, preserving leading zeroes on strings and the original order.
fn code_text(value: &Value) -> Option<Cow<'_, str>> {
    match value {
        Value::String(s) => Some(Cow::Borrowed(s)),
        Value::Number(n) => {
            let mut s = n.to_string();
            if s.ends_with(".0") {
                s.truncate(s.len() - 2);
            }
            Some(Cow::Owned(s))
        }
        _ => None,
    }
}

pub(super) fn append(xml: &mut Xml, doc: &Value, kind: Kind) -> Result<()> {
    let invoice = kind == Kind::Invoice;
    let issuer = &doc["issuerSnapshot"];
    let receiver = &doc["receiverSnapshot"];
    let sums = payload::calculate(&doc["lines"], invoice, true)?;
    if sums.totals() != doc["totals"] {
        return Err(conflict("FISCAL_XML_PRE_SIGN_AMOUNT_MISMATCH"));
    }
    let key = text(doc, "clave")?;
    let number = text(doc, "consecutive")?;
    let id = text(issuer, "identificationNumber")?;
    require(
        digits(key, 50)
            && digits(number, 20)
            && &number[8..10] == kind.code()
            && key.starts_with("506")
            && key[9..21] == format!("{id:0>12}")
            && &key[21..41] == number,
        "FISCAL_XML_IDENTITY_MISMATCH",
    )?;
    xml.field("Clave", key);
    xml.field(
        "ProveedorSistemas",
        issuer["proveedorSistemas"].as_str().unwrap_or(""),
    );
    xml.field("CodigoActividadEmisor", text(issuer, "codigoActividad")?);
    if invoice {
        text(receiver, "email")?;
    }
    if invoice && !receiver["economicActivity"].is_null() {
        let value = code_text(&receiver["economicActivity"])
            .ok_or_else(|| bad("FISCAL_XML_INVALID_RECEIVER_ACTIVITY"))?;
        let code = value.trim();
        if !code.is_empty() {
            require(
                code.encode_utf16().count() == 6,
                "FISCAL_XML_INVALID_RECEIVER_ACTIVITY",
            )?;
            xml.field("CodigoActividadReceptor", code);
        }
    }
    xml.field("NumeroConsecutivo", number);
    xml.field("FechaEmision", &local_date(text(doc, "issueDate")?)?);
    party(xml, "Emisor", issuer)?;
    if kind != Kind::Ticket || !receiver.is_null() {
        party(xml, "Receptor", receiver)?;
    }
    let condition = text(doc, "saleCondition")?;
    xml.field("CondicionVenta", condition);
    if condition == "02" {
        let days = doc["creditTermDays"]
            .as_u64()
            .filter(|d| (1..=99999).contains(d))
            .ok_or_else(|| bad("FISCAL_XML_CREDIT_TERM_REQUIRED"))?;
        require(
            doc["paymentMethod"].is_null(),
            "CREDIT_PAYMENT_METHOD_NOT_ALLOWED",
        )?;
        xml.field("PlazoCredito", &days.to_string());
    } else {
        require(
            doc["creditTermDays"].is_null(),
            "FISCAL_XML_CREDIT_TERM_NOT_ALLOWED",
        )?;
        text(doc, "paymentMethod")?;
    }
    xml.open("DetalleServicio");
    for line in &sums.lines {
        detail(xml, line)?;
    }
    xml.close("DetalleServicio");
    summary(xml, doc, &sums)?;
    if matches!(kind, Kind::CreditNote | Kind::DebitNote) {
        reference(xml, &doc["referenceSnapshot"])?;
    }
    Ok(())
}

fn party(xml: &mut Xml, tag: &'static str, p: &Value) -> Result<()> {
    let issuer = tag == "Emisor";
    if !issuer {
        text(p, "name")?;
    }
    let name = if issuer || p.get("legalName").is_some() {
        "legalName"
    } else {
        "name"
    };
    xml.open(tag);
    xml.field("Nombre", text(p, name)?);
    xml.open("Identificacion");
    let code = match text(p, "identificationType")?
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "FISICA" | "01" => "01",
        "JURIDICA" | "02" => "02",
        "DIMEX" | "03" => "03",
        "NITE" | "04" => "04",
        _ => return Err(bad("FISCAL_XML_UNSUPPORTED_CATALOG")),
    };
    xml.field("Tipo", code);
    xml.field("Numero", text(p, "identificationNumber")?);
    xml.close("Identificacion");
    description(xml, issuer, "NombreComercial", &p["tradeName"])?;
    let location = ["provincia", "canton", "distrito", "barrio", "otrasSenas"]
        .iter()
        .any(|field| !p[*field].is_null() && p[*field] != "");
    if issuer || location {
        xml.open("Ubicacion");
        for (field, element) in [
            ("provincia", "Provincia"),
            ("canton", "Canton"),
            ("distrito", "Distrito"),
        ] {
            if issuer {
                xml.field(element, text(p, field)?);
            } else {
                let code = code_text(&p[field])
                    .filter(|v| !v.trim().is_empty())
                    .ok_or_else(|| bad("INVALID_FISCAL_FIELDS"))?;
                xml.field(element, &code);
            }
        }
        description(xml, issuer, "Barrio", &p["barrio"])?;
        xml.field("OtrasSenas", text(p, "otrasSenas")?);
        xml.close("Ubicacion");
    }
    if issuer || (!p["email"].is_null() && p["email"] != "") {
        text(p, "email")?;
    }
    xml.optional("CorreoElectronico", &p["email"]);
    xml.close(tag);
    Ok(())
}

// Unlike typed issuer columns, these two fields come from the open v1
// receiver object. Never drop a supplied value before the XSD sees it.
fn description(xml: &mut Xml, issuer: bool, tag: &'static str, value: &Value) -> Result<()> {
    if issuer || value.is_null() || value.is_string() {
        xml.optional(tag, value);
    } else {
        let text = code_text(value).ok_or_else(|| bad("INVALID_FISCAL_FIELDS"))?;
        xml.field(tag, &text);
    }
    Ok(())
}

fn detail(xml: &mut Xml, l: &Line<'_>) -> Result<()> {
    let p = l.fields;
    let quantity = units(&p["quantity"])?;
    // The schema allows three decimals. Never change the ordered quantity
    // to make a five-place amount fit a three-place field.
    require(quantity % 100 == 0, "FISCAL_XML_QUANTITY_PRECISION")?;
    let subtotal = l.gross - l.discount;
    xml.open("LineaDetalle");
    xml.field("NumeroLinea", &p["lineNumber"].to_string());
    xml.field("CodigoCABYS", text(p, "cabysCode")?);
    xml.field(
        "Cantidad",
        &format!("{}.{:03}", quantity / 100000, quantity % 100000 / 100),
    );
    xml.field("UnidadMedida", text(p, "unitMeasure")?);
    xml.optional("TipoTransaccion", &p["transactionType"]);
    xml.field("Detalle", text(p, "description")?);
    xml.decimal("PrecioUnitario", units(&p["unitPrice"])?);
    xml.decimal("MontoTotal", l.gross);
    if l.discount > 0 {
        xml.open("Descuento");
        xml.decimal("MontoDescuento", l.discount);
        xml.field("CodigoDescuento", text(p, "discountCode")?);
        if p["discountCode"] == "99" {
            xml.field("CodigoDescuentoOTRO", text(p, "discountOther")?.trim());
        }
        xml.field("NaturalezaDescuento", text(p, "discountNature")?.trim());
        xml.close("Descuento");
    }
    xml.decimal("SubTotal", subtotal);
    xml.decimal("BaseImponible", subtotal);
    xml.open("Impuesto");
    xml.field("Codigo", text(p, "taxCode")?);
    xml.field("CodigoTarifaIVA", text(p, "taxRateCode")?);
    xml.decimal("Tarifa", units(&p["taxRate"])?);
    xml.decimal("Monto", l.tax);
    xml.close("Impuesto");
    xml.decimal("ImpuestoAsumidoEmisorFabrica", 0);
    xml.decimal("ImpuestoNeto", l.tax);
    xml.decimal("MontoTotalLinea", subtotal + l.tax);
    xml.close("LineaDetalle");
    Ok(())
}

fn summary(xml: &mut Xml, doc: &Value, sums: &Amounts<'_>) -> Result<()> {
    xml.open("ResumenFactura");
    xml.open("CodigoTipoMoneda");
    let currency = text(doc, "currency")?;
    require(matches!(currency, "CRC" | "USD"), "INVALID_CURRENCY")?;
    let rate = if doc["exchangeRate"].is_null() && currency == "CRC" {
        100000
    } else {
        units(&doc["exchangeRate"])?
    };
    require(rate > 0, "EXCHANGE_RATE_REQUIRED")?;
    xml.field("CodigoMoneda", currency);
    xml.decimal("TipoCambio", rate);
    xml.close("CodigoTipoMoneda");

    // Preserve first occurrence, including groups whose tax sums to zero.
    let mut groups: Vec<(&str, &str, i128)> = Vec::new();
    let (mut service, mut service_exempt, mut goods, mut goods_exempt) = (0, 0, 0, 0);
    for l in &sums.lines {
        let p = l.fields;
        let code = text(p, "taxCode")?;
        let tariff = text(p, "taxRateCode")?;
        let is_service = text(p, "cabysCode")?.as_bytes()[0] >= b'5';
        let category = match (is_service, tariff == "10") {
            (true, true) => &mut service_exempt,
            (true, false) => &mut service,
            (false, true) => &mut goods_exempt,
            (false, false) => &mut goods,
        };
        *category += l.gross;
        if let Some(group) = groups.iter_mut().find(|g| g.0 == code && g.1 == tariff) {
            group.2 += l.tax;
        } else {
            groups.push((code, tariff, l.tax));
        }
    }
    for (name, value) in [
        ("TotalServGravados", service),
        ("TotalServExentos", service_exempt),
        ("TotalMercanciasGravadas", goods),
        ("TotalMercanciasExentas", goods_exempt),
        ("TotalGravado", service + goods),
        ("TotalExento", service_exempt + goods_exempt),
    ] {
        if value > 0 {
            xml.decimal(name, value);
        }
    }
    xml.decimal("TotalVenta", sums.gross);
    if sums.discounts > 0 {
        xml.decimal("TotalDescuentos", sums.discounts);
    }
    xml.decimal("TotalVentaNeta", sums.gross - sums.discounts);
    for (code, tariff, value) in groups {
        xml.open("TotalDesgloseImpuesto");
        xml.field("Codigo", code);
        xml.field("CodigoTarifaIVA", tariff);
        xml.decimal("TotalMontoImpuesto", value);
        xml.close("TotalDesgloseImpuesto");
    }
    if sums.taxes > 0 {
        xml.decimal("TotalImpuesto", sums.taxes);
    }
    if let Some(method) = doc["paymentMethod"].as_str() {
        xml.open("MedioPago");
        xml.field("TipoMedioPago", method);
        xml.decimal("TotalMedioPago", sums.total());
        xml.close("MedioPago");
    }
    xml.decimal("TotalComprobante", sums.total());
    xml.close("ResumenFactura");
    Ok(())
}

fn reference(xml: &mut Xml, p: &Value) -> Result<()> {
    let key = text(p, "clave")?;
    let reason = text(p, "reason")?;
    let date = text(p, "issueDate")?;
    let code = text(p, "code")?;
    require(
        p["documentTypeCode"] == "01"
            && digits(key, 50)
            && &key[29..31] == "01"
            && DateTime::parse_from_rfc3339(date).is_ok()
            && adjustment::reference(code, p.get("codeOther"), reason),
        "FISCAL_XML_CORRECTION_REFERENCE_INVALID",
    )?;
    xml.open("InformacionReferencia");
    xml.field("TipoDocIR", "01");
    xml.field("Numero", key);
    let lexical = match p.get("sourceXmlDate") {
        None => date,
        Some(Value::String(s)) if *s == local_date(date)? => s,
        _ => return Err(conflict("FISCAL_XML_REFERENCE_DATE_MISMATCH")),
    };
    xml.field("FechaEmisionIR", lexical);
    xml.field("Codigo", code);
    xml.optional("CodigoReferenciaOTRO", &p["codeOther"]);
    xml.field("Razon", reason);
    xml.close("InformacionReferencia");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_does_not_fabricate_receiver_or_lose_its_identity() {
        let mut order=json!({"currency":"CRC","saleCondition":"02","creditTermDays":30,
            "lines":[{"lineNumber":1,"cabysCode":"9511000000100","unitMeasure":"Sp","description":"Cuota",
            "quantity":"1","unitPrice":"113.00","taxCode":"01","taxRateCode":"10","taxRate":"0","taxAmount":"0.00"}]});
        assert!(payload::totals(&order,true).is_err());
        let sequence="00100006040000000001";
        let mut doc=json!({"clave":format!("506271226000123456789{sequence}100000001"),
            "issueDate":"2026-12-28T02:00:12.412Z","consecutive":sequence,
            "issuerSnapshot":{"legalName":"Prueba","codigoActividad":"9609.0","email":"demo@example.test",
            "identificationNumber":"123456789","identificationType":"FISICA","proveedorSistemas":"123456789",
            "provincia":"1","canton":"01","distrito":"01","otrasSenas":"Prueba sintética"},
            "currency":order["currency"],"saleCondition":"02","creditTermDays":30,
            "lines":order["lines"],"totals":payload::ticket_totals(&order).unwrap()});
        for known in [false,true] {
            if known {
                order["receiver"]=json!({"identificationNumber":"3101000002","identificationType":"JURIDICA",
                    "name":"Receptor de prueba"});
                doc["receiverSnapshot"]=order["receiver"].clone();
            }
            assert!(payload::ticket_totals(&order).is_ok());
            let xml=sale(&doc,Kind::Ticket).unwrap();
            assert!(xml.contains("<TiqueteElectronico ") && xml.contains(sequence));
            assert_eq!(xml.contains("<Receptor>"),known);
            assert!(!xml.contains("InformacionReferencia"));
            assert!(sale(&doc,Kind::Invoice).is_err());
        }
        order["receiver"]=json!({});
        assert!(payload::ticket_totals(&order).is_err());
    }

    #[test]
    fn reference_uses_original_xml_time_without_rewriting_legacy_snapshots() {
        let utc="2026-12-28T02:00:12.412Z";
        let mut p=json!({"documentTypeCode":"01","clave":format!("{}01{}","0".repeat(29),"0".repeat(19)),
            "issueDate":utc, "code":"01", "reason":"Anulación total"});
        let mut legacy=Xml::new(Kind::CreditNote);
        reference(&mut legacy,&p).unwrap();
        assert!(legacy.0.contains(&format!("<FechaEmisionIR>{utc}</FechaEmisionIR>")));
        p["sourceXmlDate"]=json!(local_date(utc).unwrap());
        for kind in [Kind::CreditNote, Kind::DebitNote] {
            let mut note=Xml::new(kind);
            reference(&mut note,&p).unwrap();
            assert!(note.0.contains("<FechaEmisionIR>2026-12-27T20:00:12-06:00</FechaEmisionIR>"));
        }
        p["sourceXmlDate"]=json!("2026-12-27T20:00:13-06:00");
        assert!(reference(&mut Xml::new(Kind::CreditNote),&p).is_err());
    }
    #[test]
    fn incomplete_stored_references_cannot_be_prepared() {
        let mut snapshot = json!({"documentTypeCode":"01","clave":format!("{}01{}","0".repeat(29),"0".repeat(19)),
            "issueDate":"2026-12-01T00:00:00.000Z","reason":"Motivo de la orden"});
        for kind in [Kind::CreditNote, Kind::DebitNote] {
            for code in ["99", "09", "10", "12"] {
                snapshot["code"] = json!(code);
                let error = reference(&mut Xml::new(kind), &snapshot).unwrap_err();
                assert_eq!(error.code, "FISCAL_XML_CORRECTION_REFERENCE_INVALID");
            }
            snapshot["code"] = json!("99");
            snapshot["codeOther"] = json!("\u{200b}".repeat(5));
            let error = reference(&mut Xml::new(kind), &snapshot).unwrap_err();
            assert_eq!(error.code, "FISCAL_XML_CORRECTION_REFERENCE_INVALID");
            snapshot["code"] = json!("02");
            snapshot["codeOther"] = json!("Otra referencia");
            assert!(reference(&mut Xml::new(kind), &snapshot).is_err());
            snapshot.as_object_mut().unwrap().remove("codeOther");
            reference(&mut Xml::new(kind), &snapshot).unwrap();
        }
    }
}
