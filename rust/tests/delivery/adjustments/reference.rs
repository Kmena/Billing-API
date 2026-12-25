use super::*;

// Reuse the previously accepted orders after VA has restarted the API.
async fn earlier(db: &PgPool, client: &App, path: &str, key: &str) {
    let (id, order): (Uuid, Value) = sqlx::query_as(
        "SELECT id,jsonb_build_object(
        'sourceDocumentId',source_fiscal_document_id,'adjustment',reference_snapshot->>'adjustment',
        'referenceReason',reference_snapshot->>'reason','referenceCode',reference_snapshot->>'code',
        'lines',lines) FROM fiscal_documents WHERE idempotency_key=$1 AND status='ACCEPTED'
        AND NOT (reference_snapshot ? 'codeOther')",
    )
    .bind(key)
    .fetch_one(db)
    .await
    .unwrap();
    let before = fiscal_snapshot(db).await;
    let previous = create(client, path, key, &order, 201).await;
    assert_eq!(previous["id"], id.to_string());
    assert!(previous["referenceSnapshot"].get("codeOther").is_none());
    assert_eq!(before, fiscal_snapshot(db).await);
    println!("VB recovered {key} {id} without referenceCodeOther");
}

async fn invalid(db: &PgPool, client: &App, path: &str, kind: &str, order: &Value) {
    let before = fiscal_snapshot(db).await;
    for code in ["99", "12", "09", "10", "11", "03"] {
        let mut bad = order.clone();
        bad["referenceCode"] = json!(code);
        let key = format!("qa-{kind}-{code}");
        let error = create(client, path, &key, &bad, 400).await;
        assert_eq!(error["error"]["code"], "CORRECTION_REFERENCE_INVALID");
        println!("VB {key} 400 CORRECTION_REFERENCE_INVALID");
    }
    for detail in [
        Value::Null,
        json!(12345),
        json!(""),
        json!("     "),
        json!("    abc    "),
        json!("áéí🧾"),
        json!("ñ".repeat(101)),
    ] {
        let mut bad = order.clone();
        bad["referenceCode"] = json!("99");
        bad["referenceCodeOther"] = detail;
        let error = create(client, path, "rb-invalid", &bad, 400).await;
        assert_eq!(error["error"]["code"], "CORRECTION_REFERENCE_INVALID");
    }
    for detail in [json!("Extra"), Value::Null] {
        let mut bad = order.clone();
        bad["referenceCodeOther"] = detail;
        let error = create(client, path, "rb-invalid", &bad, 400).await;
        assert_eq!(error["error"]["code"], "CORRECTION_REFERENCE_INVALID");
    }
    let mut bad = order.clone();
    bad["referenceCode"] = json!("99");
    bad["referenceCodeOther"] = json!("Extra");
    bad.as_object_mut().unwrap().remove("referenceReason");
    create(client, path, "rb-invalid", &bad, 400).await;
    assert_eq!(before, fiscal_snapshot(db).await);
    println!(
        "VB {kind} invalid details, missing reason and ordinary code with extra field denied without fiscal effects or calls"
    );
}

async fn signed_reference(db: &PgPool, client: &App, path: &str, doc: &Value, order: &Value) {
    let item:Uuid=sqlx::query_scalar("SELECT a.id FROM fiscal_artifacts a
        JOIN fiscal_documents d ON d.id=a.fiscal_document_id
        JOIN fiscal_note_audit n ON n.fiscal_document_id=d.id AND n.request_hash=d.request_hash
        JOIN fiscal_idempotency_keys k ON k.fiscal_document_id=d.id AND k.request_hash=d.request_hash
        JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=d.id AND x.signed_xml_sha256=a.sha256
        WHERE d.id=$1 AND d.status='ACCEPTED' AND a.type='SIGNED_XML' AND x.xsd_validation_status='VALID'
        AND x.signature_verified_at IS NOT NULL AND d.reference_snapshot=$2")
        .bind(doc["id"].as_str().unwrap().parse::<Uuid>().unwrap()).bind(&doc["referenceSnapshot"])
        .fetch_one(db).await.unwrap();
    let route = format!(
        "{path}/{}/artifacts/{item}/download",
        doc["id"].as_str().unwrap()
    );
    let bytes = expect(http(client, "GET", &route, "").await, 200);
    let xml = bytes.as_str().unwrap();
    let rows: Vec<(String, Option<String>, String)> = sqlx::query_as(
        r#"SELECT code,other,reason FROM XMLTABLE(
        '/*/*[local-name()="InformacionReferencia"]' PASSING XMLPARSE(DOCUMENT $1)
        COLUMNS code text PATH '*[local-name()="Codigo"]',
        other text PATH '*[local-name()="CodigoReferenciaOTRO"]',
        reason text PATH '*[local-name()="Razon"]')"#,
    )
    .bind(xml)
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    let (code, detail, reason) = &rows[0];
    assert_eq!(order["referenceCode"], *code);
    assert_eq!(order["referenceReason"], *reason);
    assert_eq!(
        order.get("referenceCodeOther").and_then(Value::as_str),
        detail.as_deref()
    );
    if let Some(text) = detail {
        assert_ne!(text, reason);
        assert_eq!(xml.matches("<CodigoReferenciaOTRO>").count(), 1);
        assert!(xml.contains("<Codigo>99</Codigo><CodigoReferenciaOTRO>"));
        assert!(xml.contains("</CodigoReferenciaOTRO><Razon>"));
        assert_eq!(xml.contains("&lt;&amp;"), text.contains("<&"));
        if text.contains("& <") {
            assert!(xml.contains("&amp; &lt;"));
        }
    } else {
        assert!(!xml.contains("CodigoReferenciaOTRO"));
    }
}

fn note(invoice: &Value, mode: &str) -> Value {
    json!({"sourceDocumentId":invoice["id"],"adjustment":mode,"referenceCode":"02",
        "referenceReason":"Ajuste sintetico","lines":[{"lineNumber":1,"cabysCode":"8313100000100",
        "unitMeasure":"Unid","description":"Ajuste","quantity":"1","unitPrice":"400","taxCode":"01",
        "taxRateCode":"08","taxRate":"13","taxAmount":"52"}]})
}

pub(in crate::delivery) async fn verify(db: &PgPool, base: &str, client: &App, sale: &Value) {
    let mut worker = child(false, true);
    let fe = format!("{base}/invoices");
    let invoice = create(client, &fe, "rb-fe", sale, 201).await;
    submit(db, client, &fe, &invoice, "ACCEPTED").await;
    let before = fiscal_snapshot(db).await;
    let five = "Á<&🧾é";
    let hundred = format!(" {five}{} ", "ñ".repeat(93));
    assert_eq!(five.chars().count(), 5);
    assert_eq!(hundred.chars().count(), 100);
    for (kind, resource, mode, key) in [
        ("nd", "debit-notes", "INCREASE", "nd-accept"),
        ("nc", "credit-notes", "PARTIAL", "nc-1"),
    ] {
        let path = format!("{base}/{resource}");
        earlier(db, client, &path, key).await;
        let base_order = note(&invoice, mode);
        invalid(db, client, &path, kind, &base_order).await;
        for (suffix, value) in [
            ("ordinary", None),
            ("5", Some(five)),
            ("100", Some(hundred.as_str())),
        ] {
            let key = format!("rb-{kind}-{suffix}");
            let mut order = base_order.clone();
            if let Some(text) = value {
                order["referenceCode"] = json!("99");
                order["referenceCodeOther"] = json!(text);
            }
            let doc = create(client, &path, &key, &order, 201).await;
            let reference = &doc["referenceSnapshot"];
            assert_eq!(reference.get("codeOther"), order.get("referenceCodeOther"));
            assert_eq!(reference["reason"], order["referenceReason"]);
            assert_eq!(reference["code"], order["referenceCode"]);
            let saved = fiscal_snapshot(db).await;
            assert_eq!(doc, create(client, &path, &key, &order, 201).await);
            if value.is_some() {
                let mut changed = order.clone();
                changed["referenceCodeOther"] = json!("Detalle cambiado");
                let rejected = create(client, &path, &key, &changed, 409).await;
                assert_eq!(
                    rejected["error"]["code"],
                    "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"
                );
            }
            assert_eq!(saved, fiscal_snapshot(db).await);
            submit(db, client, &path, &doc, "ACCEPTED").await;
            signed_reference(db, client, &path, &doc, &order).await;
            println!(
                "VB {key} {} {} signed reference and reason match, replay 201",
                doc["id"], doc["consecutive"]
            );
        }
    }
    let after = fiscal_snapshot(db).await;
    for name in [
        "fiscal_documents",
        "fiscal_note_audit",
        "fiscal_jobs",
        "fiscal_submissions",
        "fiscal_xml_artifacts",
        "fiscal_idempotency_keys",
    ] {
        assert_eq!(after[name].0, before[name].0 + 6);
    }
    assert_eq!(after["qx_calls"].0, before["qx_calls"].0 + 24);
    assert_eq!(
        after["fiscal_artifacts"].0,
        before["fiscal_artifacts"].0 + 12
    );
    println!(
        "VB six independent notes, 24 simulated calls, 12 signed/response artifacts, changed detail 409"
    );
    padding(db, base, client, sale).await;
    worker.kill().await.unwrap();
}

async fn padding(db: &PgPool, base: &str, client: &App, sale: &Value) {
    let fe = format!("{base}/invoices");
    let invoice = create(client, &fe, "rb-padding", sale, 201).await;
    assert_eq!(invoice["totals"]["totalAmount"], "1017.00000");
    submit(db, client, &fe, &invoice, "ACCEPTED").await;
    let before = fiscal_snapshot(db).await;
    for (kind, resource, mode) in [
        ("nd", "debit-notes", "INCREASE"),
        ("nc", "credit-notes", "PARTIAL"),
    ] {
        let path = format!("{base}/{resource}");
        let mut order = note(&invoice, mode);
        order["referenceCode"] = json!("99");
        let unchanged = fiscal_snapshot(db).await;
        for (label, detail) in [
            ("blank", "\u{200b}".repeat(5)),
            ("nbsp", "\u{a0}".repeat(5)),
            (
                "mixed",
                "\u{200b} \u{a0}\u{200c} \u{2060}\u{feff}".to_owned(),
            ),
            (
                "padded",
                "\u{2060}  a\u{200b}b\u{200c}c\u{200d}d \u{a0}\u{feff}".to_owned(),
            ),
            ("101", format!("abcde{}", "\u{200d}".repeat(96))),
        ] {
            let key = format!("qa-{kind}-{label}");
            order["referenceCodeOther"] = json!(detail);
            let rejected = create(client, &path, &key, &order, 400).await;
            assert_eq!(rejected["error"]["code"], "CORRECTION_REFERENCE_INVALID");
            println!(
                "VB2 {key} 400 CORRECTION_REFERENCE_INVALID chars={} calls=0",
                detail.chars().count()
            );
        }
        assert_eq!(unchanged, fiscal_snapshot(db).await);
        for (label, detail, other) in [
            ("useful", "A\r\nB & < C", "A\nB & < C"),
            ("joined", "東京\u{200d}大阪市", "東京大阪市"),
        ] {
            let key = format!("qa-{kind}-{label}");
            order["referenceCodeOther"] = json!(detail);
            let doc = create(client, &path, &key, &order, 201).await;
            assert_eq!(doc["referenceSnapshot"]["codeOther"], detail);
            let saved = fiscal_snapshot(db).await;
            assert_eq!(create(client, &path, &key, &order, 201).await, doc);
            let mut changed = order.clone();
            changed["referenceCodeOther"] = json!(other);
            let error = create(client, &path, &key, &changed, 409).await;
            assert_eq!(
                error["error"]["code"],
                "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"
            );
            assert_eq!(saved, fiscal_snapshot(db).await);
            submit(db, client, &path, &doc, "ACCEPTED").await;
            signed_reference(db, client, &path, &doc, &order).await;
            let posts: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM qx_calls WHERE scenario=$1 AND phase='POST'",
            )
            .bind(&key)
            .fetch_one(db)
            .await
            .unwrap();
            assert_eq!(posts, 1);
            println!(
                "VB2 {key} {} XMLTABLE matched {:?} replay 201 changed 409 POST=1 ACCEPTED",
                doc["consecutive"], detail
            );
        }
    }
    let after = fiscal_snapshot(db).await;
    assert_eq!(
        after["fiscal_documents"].0,
        before["fiscal_documents"].0 + 4
    );
    assert_eq!(
        after["fiscal_artifacts"].0,
        before["fiscal_artifacts"].0 + 8
    );
    assert_eq!(after["qx_calls"].0, before["qx_calls"].0 + 16);
    println!("VB2 four independent notes, 16 calls, eight artifacts");
}
