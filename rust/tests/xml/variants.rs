use super::*;
use billing_read::{access::Denied, emission::xml::ValidatedXml};

pub(super) async fn check(
    db: &PgPool,
    authorized: &App,
    wrong: &App,
    sale: &Value,
    target: Target,
) {
    let snapshot = fiscal_snapshot(db).await;
    let mut missing = sale.clone();
    missing["receiver"].as_object_mut().unwrap().remove("name");
    missing["receiver"]["legalName"] = json!("Sociedad de Prueba");
    let error = expect(
        request(db, authorized, "invoices", "vb-missing-name", &missing).await,
        400,
    );
    assert_eq!(error["error"]["code"], "INVALID_FISCAL_FIELDS");
    assert_eq!(fiscal_snapshot(db).await, snapshot);
    for email in [None, Some(Value::Null), Some(json!("")), Some(json!(12345))] {
        let mut bad = sale.clone();
        let receiver = bad["receiver"].as_object_mut().unwrap();
        receiver.remove("email");
        if let Some(value) = email {
            receiver.insert("email".into(), value);
        }
        let error = expect(
            request(db, authorized, "invoices", "vc-bad-email", &bad).await,
            400,
        );
        assert_eq!(error["error"]["code"], "INVALID_FISCAL_FIELDS");
        assert_eq!(fiscal_snapshot(db).await, snapshot);
    }
    for (key, fields, failure) in [
        ("vb-name", json!({"legalName":"Sociedad de Prueba"}), None),
        ("vb-activity", json!({"economicActivity":123456}), None),
        (
            "vb-address",
            json!({"provincia":1,"canton":"01","distrito":"02","otrasSenas":"Entrada de prueba"}),
            None,
        ),
        (
            "vb-short",
            json!({"economicActivity":12345}),
            Some("FISCAL_XML_INVALID_RECEIVER_ACTIVITY"),
        ),
        (
            "vb-partial",
            json!({"provincia":1,"canton":"01"}),
            Some("INVALID_FISCAL_FIELDS"),
        ),
    ] {
        let mut order = sale.clone();
        let receiver = &mut order["receiver"];
        receiver["name"] = json!("Receptor de prueba");
        receiver
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let (id, result) = prepare_order(db, authorized, wrong, target, key, &order).await;
        if let Some(expected) = failure {
            let error = result.err().unwrap();
            assert_eq!((error.status, error.code.as_str()), (400, expected));
            println!("VB {key} local 400 {expected}");
        } else {
            let doc = result.unwrap();
            let xml = doc.as_str();
            let receiver = xml
                .split("<Receptor>")
                .nth(1)
                .unwrap()
                .split("</Receptor>")
                .next()
                .unwrap();
            let name = if key == "vb-name" {
                "Sociedad de Prueba"
            } else {
                "Receptor de prueba"
            };
            assert!(receiver.starts_with(&format!("<Nombre>{name}</Nombre>")));
            assert_eq!(
                xml.contains("<CodigoActividadReceptor>"),
                key == "vb-activity"
            );
            if key == "vb-activity" {
                assert!(xml.contains("<CodigoActividadReceptor>123456</CodigoActividadReceptor>"));
            }
            assert_eq!(receiver.contains("<Ubicacion>"), key == "vb-address");
            if key == "vb-address" {
                assert!(receiver.contains("<Ubicacion><Provincia>1</Provincia><Canton>01</Canton><Distrito>02</Distrito><OtrasSenas>Entrada de prueba</OtrasSenas></Ubicacion>"));
            }
            println!("VB44 {id} {:x} {key}", Sha256::digest(xml));
        }
    }
    let orders: Value = serde_json::from_str(&std::env::var("QX_XML_ORDERS").unwrap()).unwrap();
    let cases = orders.as_object().unwrap();
    assert_eq!(cases.len(), 15);
    for (key, order) in cases {
        let (id, result) = prepare_order(db, authorized, wrong, target, key, order).await;
        if key.contains("-short-") {
            let error = result.err().unwrap();
            assert_eq!(
                (error.status, error.code.as_str()),
                (422, "FISCAL_XML_VALIDATION_FAILED")
            );
            println!("VC44 {id} {} {key} {}", error.code, error.status);
        } else {
            let doc = result.unwrap();
            let xml = doc.as_str();
            check_optional_nodes(xml, key);
            println!("VC44 {id} {:x} {key}", Sha256::digest(xml));
        }
    }
}

async fn prepare_order(
    db: &PgPool,
    authorized: &App,
    wrong: &App,
    target: Target,
    key: &str,
    order: &Value,
) -> (Uuid, Result<ValidatedXml, Denied>) {
    let security = "SELECT count(*) FROM audit_logs WHERE event_class='SECURITY'";
    let reply = expect(request(db, authorized, "invoices", key, order).await, 201);
    let id: Uuid = reply["id"].as_str().unwrap().parse().unwrap();
    let stored: Value =
        sqlx::query_scalar("SELECT receiver_snapshot FROM fiscal_documents WHERE id=$1")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(stored, order["receiver"]);
    let snapshot = fiscal_snapshot(db).await;
    let events = count(db, security).await;
    assert_eq!(
        prepare(db, &wrong.headers, target, Kind::Invoice, id)
            .await
            .err()
            .unwrap()
            .status,
        403
    );
    assert_eq!(fiscal_snapshot(db).await, snapshot);
    let result = prepare(db, &authorized.headers, target, Kind::Invoice, id).await;
    assert_eq!(fiscal_snapshot(db).await, snapshot);
    assert_eq!(count(db, security).await, events + 2);
    (id, result)
}

fn check_optional_nodes(xml: &str, key: &str) {
    let party = xml
        .split_once("<Receptor>")
        .unwrap()
        .1
        .split_once("</Receptor>")
        .unwrap()
        .0;
    let trade = match key {
        "vc-trade-number" | "vc-trade-string" => "<NombreComercial>2026</NombreComercial>",
        "vc-both" => "<NombreComercial>Café &amp; Sol</NombreComercial>",
        _ => "",
    };
    let barrio = match key {
        "vc-barrio-number" | "vc-barrio-string" => "<Barrio>12345</Barrio>",
        "vc-both" => "<Barrio>00123</Barrio>",
        _ => "",
    };
    let mut expected = String::from(
        "<Nombre>Receptor de prueba</Nombre><Identificacion><Tipo>02</Tipo><Numero>3101000001</Numero></Identificacion>",
    );
    expected.push_str(trade);
    if key.starts_with("vc-barrio-") || key == "vc-both" {
        expected.push_str(&format!("<Ubicacion><Provincia>1</Provincia><Canton>01</Canton><Distrito>02</Distrito>{barrio}<OtrasSenas>Entrada de prueba</OtrasSenas></Ubicacion>"));
    }
    expected.push_str("<CorreoElectronico>compra@example.invalid</CorreoElectronico>");
    assert_eq!(party, expected);
}
