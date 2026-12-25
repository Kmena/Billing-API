use super::*;
use billing_read::{
    access::{Environment, Target},
    emission::xml::{Kind, prepare},
};
use sha2::{Digest, Sha256};

mod variants;

pub async fn check(db: &PgPool, authorized: &App, wrong: &App, sale: &Value) {
    let target = Target {
        company: A.parse().unwrap(),
        environment: Environment::Sandbox,
    };
    let mut mixed = sale.clone();
    mixed["receiver"]["name"] = json!("Azúcar & Café");
    mixed["receiver"]["economicActivity"] = json!("123456");
    let exempt = json!({"lineNumber":2,"description":"Cámara <enero>","cabysCode":"8313100000100",
        "unitMeasure":"Sp","transactionType":"07","quantity":"1.5","unitPrice":"10.00001",
        "taxAmount":"0","taxRate":"0","taxCode":"01","taxRateCode":"10"});
    let zero = json!({"lineNumber":3,"description":"Redondeo","cabysCode":"0313100000100",
        "unitMeasure":"Unid","quantity":"0.1","unitPrice":"0.00001",
        "taxAmount":"0","taxRate":"13","taxCode":"01","taxRateCode":"08"});
    let covered = json!({"lineNumber":4,"description":"Descuento total","cabysCode":"0313100000100",
        "unitMeasure":"Unid","quantity":"1","unitPrice":"10","discountAmount":"10",
        "discountCode":"99","discountOther":"Otro descuento","discountNature":"Prueba",
        "taxAmount":"0","taxRate":"13","taxCode":"01","taxRateCode":"08"});
    mixed["lines"] = json!([sale["lines"][0], exempt, zero, covered]);
    let snapshot = fiscal_snapshot(db).await;
    for (field, value, expected) in [
        ("quantity", "1", "FISCAL_XML_UNSUPPORTED_ZERO_TAX_TREATMENT"),
        ("unitPrice", "100", "FISCAL_ZERO_TAX_AMOUNT_INCONSISTENT"),
        ("taxRateCode", "11", "FISCAL_ZERO_TAX_TREATMENT_UNSUPPORTED"),
        ("taxRateCode", "10", "FISCAL_EXEMPT_TAX_INCONSISTENT"),
    ] {
        let mut bad = mixed.clone();
        bad["lines"][2][field] = json!(value);
        let failure = expect(
            request(db, authorized, "invoices", "mixed", &bad).await,
            400,
        );
        assert_eq!(failure["error"]["code"], expected);
    }
    for decision in ["REJECT", "PARTIAL"] {
        let mut order = message(decision, 99);
        for reason in [
            None,
            Some("    "),
            Some("abcd"),
            Some("a".repeat(161).as_str()),
        ] {
            order.as_object_mut().unwrap().remove("reason");
            if let Some(value) = reason {
                order["reason"] = json!(value);
            }
            let result = expect(
                request(
                    db,
                    authorized,
                    "receiver-messages",
                    &Uuid::new_v4().to_string(),
                    &order,
                )
                .await,
                422,
            );
            assert_eq!(result["code"], "INVALID_REASON");
        }
    }
    for (field, value) in [
        ("taxToCredit", "13.00001"),
        ("applicableExpense", "113.00001"),
        ("taxCondition", "09"),
    ] {
        let mut order = message("PARTIAL", 99);
        order[field] = json!(value);
        expect(
            request(
                db,
                authorized,
                "receiver-messages",
                &Uuid::new_v4().to_string(),
                &order,
            )
            .await,
            400,
        );
    }
    assert_eq!(fiscal_snapshot(db).await, snapshot);
    let doc = expect(
        request(db, authorized, "invoices", "mixed", &mixed).await,
        201,
    );
    assert_eq!(doc["totals"]["totalAmount"], "1032.00002");
    let snapshot = fiscal_snapshot(db).await;
    for (kind, key, ty) in [
        (Kind::Invoice, "mixed", "INVOICE"),
        (Kind::Invoice, "sale", "INVOICE"),
        (Kind::Invoice, "credit", "INVOICE"),
        (Kind::DebitNote, "sale", "DEBIT_NOTE"),
        (Kind::CreditNote, "sale", "CREDIT_NOTE"),
    ] {
        let id:Uuid=sqlx::query_scalar("SELECT id FROM fiscal_documents WHERE company_id=$1 AND idempotency_key=$2 AND type::text=$3")
            .bind(target.company).bind(key).bind(ty).fetch_one(db).await.unwrap();
        let prepared = prepare(db, &authorized.headers, target, kind, id)
            .await
            .unwrap_or_else(|err| panic!("XML {ty} {key}: {}", err.code));
        assert_eq!(prepared.kind(), kind);
        let xml = prepared.as_str();
        println!("XML44 {id} {:x}", Sha256::digest(xml));
        if key == "mixed" {
            check_lines(xml);
            assert_eq!(
                prepare(db, &wrong.headers, target, kind, id)
                    .await
                    .err()
                    .unwrap()
                    .status,
                403
            );
            for (name, alteration, expected) in [
                (
                    "description",
                    json!("x".repeat(250)),
                    "FISCAL_XML_VALIDATION_FAILED",
                ),
                (
                    "quantity",
                    json!("1.50001"),
                    "FISCAL_XML_PRE_SIGN_AMOUNT_MISMATCH",
                ),
            ] {
                let update = "UPDATE fiscal_documents SET lines=jsonb_set(lines,ARRAY['1',$2],$3) WHERE id=$1";
                sqlx::query(update)
                    .bind(id)
                    .bind(name)
                    .bind(alteration)
                    .execute(db)
                    .await
                    .unwrap();
                let error = prepare(db, &authorized.headers, target, kind, id)
                    .await
                    .err()
                    .unwrap();
                assert_eq!(error.code, expected);
                sqlx::query(update)
                    .bind(id)
                    .bind(name)
                    .bind(&mixed["lines"][1][name])
                    .execute(db)
                    .await
                    .unwrap();
            }
        } else if key == "credit" {
            assert!(xml.contains("<PlazoCredito>30</PlazoCredito>"));
            assert!(!xml.contains("<MedioPago>"));
            assert!(xml.contains("<TipoCambio>520.12345</TipoCambio>"));
        } else if kind != Kind::Invoice {
            assert!(xml.contains("<InformacionReferencia><TipoDocIR>01</TipoDocIR>"));
            assert!(xml.contains("<Razon>Prueba de laboratorio</Razon>"));
        }
    }
    check_messages(db, authorized, target).await;
    assert_eq!(fiscal_snapshot(db).await, snapshot);
    variants::check(db, authorized, wrong, sale, target).await;
    println!(
        "05 A-D: exact lines, summary and message evidence. No changes outside security audits"
    );
}
fn check_lines(xml: &str) {
    assert_eq!(xml.matches("<LineaDetalle>").count(), 4);
    assert!(xml.contains("Azúcar &amp; Café"));
    assert!(xml.contains("Cámara &lt;enero&gt;"));
    assert!(xml.contains("<Cantidad>1.500</Cantidad>"));
    assert!(xml.contains("<TipoTransaccion>07</TipoTransaccion>"));
    let lines: Vec<_> = xml
        .split("<LineaDetalle>")
        .skip(1)
        .map(|s| s.split("</LineaDetalle>").next().unwrap())
        .collect();
    for (line, rate, base, net) in [
        (0, "08", "900.00000", "117.00000"),
        (1, "10", "15.00002", "0.00000"),
        (2, "08", "0.00000", "0.00000"),
        (3, "08", "0.00000", "0.00000"),
    ] {
        assert!(lines[line].contains(&format!("<BaseImponible>{base}</BaseImponible>")));
        assert!(lines[line].contains(&format!("<CodigoTarifaIVA>{rate}</CodigoTarifaIVA>")));
        assert!(lines[line].contains(&format!("<ImpuestoNeto>{net}</ImpuestoNeto>")));
    }
    for (tag, value) in [
        ("TotalServGravados", "1000.00000"),
        ("TotalServExentos", "15.00002"),
        ("TotalMercanciasGravadas", "10.00000"),
        ("TotalGravado", "1010.00000"),
        ("TotalExento", "15.00002"),
        ("TotalVenta", "1025.00002"),
        ("TotalDescuentos", "110.00000"),
        ("TotalVentaNeta", "915.00002"),
        ("TotalImpuesto", "117.00000"),
        ("TotalComprobante", "1032.00002"),
    ] {
        assert!(xml.contains(&format!("<{tag}>{value}</{tag}>")));
    }
    assert_eq!(xml.matches("<TotalDesgloseImpuesto>").count(), 2);
    assert!(xml.contains("<CodigoTarifaIVA>10</CodigoTarifaIVA><TotalMontoImpuesto>0.00000"));
}
async fn check_messages(db: &PgPool, authorized: &App, target: Target) {
    for (kind, code, message) in [
        (Kind::Accept, "05", 1),
        (Kind::Partial, "06", 2),
        (Kind::Reject, "07", 3),
    ] {
        let (id,key,confirmed):(Uuid,String,String)=sqlx::query_as("SELECT id,invoice_key,
            to_char(created_at AT TIME ZONE 'America/Costa_Rica','YYYY-MM-DD\"T\"HH24:MI:SS')||'-06:00'
            FROM receiver_messages WHERE company_id=$1 AND receiver_sequence=$2")
            .bind(target.company).bind(format!("00100001{code}0000000001")).fetch_one(db).await.unwrap();
        let result = prepare(db, &authorized.headers, target, kind, id)
            .await
            .unwrap();
        let xml = result.as_str();
        let reason = match message {
            1 => "",
            2 => "<DetalleMensaje>Entrega parcial de azúcar &amp; café</DetalleMensaje>",
            _ => "<DetalleMensaje>Entrega incompleta</DetalleMensaje>",
        };
        let details = if message == 2 {
            "<CodigoActividad>123456</CodigoActividad><CondicionImpuesto>02</CondicionImpuesto><MontoTotalImpuestoAcreditar>10.12345</MontoTotalImpuestoAcreditar><MontoTotalDeGastoAplicable>90.50000</MontoTotalDeGastoAplicable>"
        } else {
            ""
        };
        assert!(xml.ends_with(&format!("<Clave>{key}</Clave><NumeroCedulaEmisor>3101000002</NumeroCedulaEmisor><FechaEmisionDoc>{confirmed}</FechaEmisionDoc><Mensaje>{message}</Mensaje>{reason}<MontoTotalImpuesto>13.00000</MontoTotalImpuesto>{details}<TotalFactura>113.00000</TotalFactura><NumeroCedulaReceptor>3101000001</NumeroCedulaReceptor><NumeroConsecutivoReceptor>00100001{code}0000000001</NumeroConsecutivoReceptor></MensajeReceptor>")));
        println!("05 D: {code}/{message}, total 113.00000, tax 13.00000, XSD success");
        if message == 2 {
            sqlx::query("UPDATE receiver_messages SET total=90 WHERE id=$1")
                .bind(id)
                .execute(db)
                .await
                .unwrap();
            assert_eq!(
                prepare(db, &authorized.headers, target, kind, id)
                    .await
                    .err()
                    .unwrap()
                    .code,
                "RECEIVER_INVOICE_MISMATCH"
            );
            sqlx::query("UPDATE receiver_messages SET total=113 WHERE id=$1")
                .bind(id)
                .execute(db)
                .await
                .unwrap();
        }
    }
}
