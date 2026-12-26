use super::*;
pub(super) mod accumulated;
pub(super) mod anniversary;
pub(super) mod debit_lines;
pub(super) mod reference;
use sha2::{Digest, Sha256};

pub(super) async fn submit(db: &PgPool, app: &App, route: &str, doc: &Value, terminal: &str) {
    let id = doc["id"].as_str().unwrap();
    let path = format!("{route}/{id}");
    let prepared = expect(
        http(
            app,
            "POST",
            &format!("/api/v1/fiscal-documents/{id}/prepare-xml"),
            "{}",
        )
        .await,
        201,
    );
    assert_eq!(prepared["status"], "READY_TO_SUBMIT");
    assert_eq!(prepared["fiscalDocumentId"], id);
    assert!(prepared["signatureVerifiedAt"].is_string());
    let queued = expect(
        http(app, "POST", &format!("{path}/submit"), "{}").await,
        202,
    );
    let sid = queued["submissionId"].as_str().unwrap();
    assert_eq!(queued["status"], "QUEUED");
    assert_eq!(queued["clave"], doc["clave"]);
    assert_eq!(queued["documentId"], id);
    until(
        db,
        &format!("submission_id='{sid}' AND result='{terminal}'"),
    )
    .await;
    let status = expect(
        http(app, "GET", &format!("{path}/submission"), "").await,
        200,
    );
    assert_eq!(status["status"], terminal);
    assert_eq!(status["submissionId"], sid);
    assert_eq!(status["attemptCount"], 1);
    let phases: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.phase,a.result FROM fiscal_attempts a
        JOIN fiscal_jobs j ON j.id=a.job_id WHERE j.submission_id=$1 ORDER BY a.lease_version",
    )
    .bind(sid.parse::<Uuid>().unwrap())
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(status["reconciliationAttemptCount"], 1, "{phases:?}");
    assert_eq!(
        phases,
        [
            ("TOKEN", "AUTHENTICATED"),
            ("VALIDATE", "VALIDATED"),
            ("POST", "ACKNOWLEDGED"),
            ("QUERY", terminal)
        ]
        .map(|(phase, result)| (phase.to_owned(), result.to_owned()))
    );
    artifacts(app, &path, doc, &prepared, &status, terminal).await;
}

pub(super) async fn artifacts(
    app: &App,
    path: &str,
    doc: &Value,
    prepared: &Value,
    status: &Value,
    terminal: &str,
) {
    let items = expect(
        http(app, "GET", &format!("{path}/artifacts"), "").await,
        200,
    );
    let items = items.as_array().unwrap();
    assert_eq!(items.len(), 2);
    for artifact in items {
        let aid = artifact["id"].as_str().unwrap();
        let data = expect(
            http(app, "GET", &format!("{path}/artifacts/{aid}/download"), "").await,
            200,
        );
        let xml = data.as_str().unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(xml)), artifact["sha256"]);
        assert!(xml.contains(doc["clave"].as_str().unwrap()));
        if artifact["type"] == "SIGNED_XML" {
            assert_eq!(artifact["sha256"], prepared["signedXmlSha256"]);
            assert!(
                xml.contains("SignatureValue")
                    && xml.contains(doc["consecutive"].as_str().unwrap())
            );
            assert!(xml.contains(&format!(
                "<TotalComprobante>{}</TotalComprobante>",
                doc["totals"]["totalAmount"].as_str().unwrap()
            )));
            if doc["type"] != "INVOICE" {
                let root = if doc["type"] == "CREDIT_NOTE" {
                    "NotaCreditoElectronica"
                } else {
                    "NotaDebitoElectronica"
                };
                assert!(xml.contains(&format!("<{root} ")));
                let reference = &doc["referenceSnapshot"];
                for (name, key) in [
                    ("Numero", "clave"),
                    ("FechaEmisionIR", "issueDate"),
                    ("Codigo", "code"),
                    ("Razon", "reason"),
                ] {
                    assert!(xml.contains(&format!(
                        "<{name}>{}</{name}>",
                        reference[key].as_str().unwrap()
                    )));
                }
            }
        } else {
            assert_eq!(artifact["type"], "HACIENDA_RESPONSE_XML");
            assert_eq!(artifact["sha256"], status["responseSha256"]);
            assert!(xml.contains(if terminal == "ACCEPTED" {
                "<Mensaje>1</Mensaje>"
            } else {
                "<Mensaje>3</Mensaje>"
            }));
        }
    }
    println!(
        "08 {terminal} {} {} XML, signature, reference and response",
        doc["consecutive"], doc["totals"]["totalAmount"]
    );
}

async fn create(app: &App, path: &str, key: &str, order: &Value, code: u16) -> Value {
    expect(
        keyed(app, "POST", path, &order.to_string(), key).await,
        code,
    )
}
pub(super) async fn verify(db: &PgPool, base: &str, client: &App, wrong: &App, sale: &Value) {
    let fe = format!("{base}/invoices");
    let credit = format!("{base}/credit-notes");
    let debit = format!("{base}/debit-notes");
    let mut worker = child(false, true);
    let first = create(client, &fe, "original-1", sale, 201).await;
    submit(db, client, &fe, &first, "ACCEPTED").await;
    let second = create(client, &fe, "original-2", sale, 201).await;
    submit(db, client, &fe, &second, "ACCEPTED").await;
    let total = json!({"sourceDocumentId":first["id"],"adjustment":"TOTAL","referenceCode":"01",
        "referenceReason":"Anulacion expresa","lines":first["lines"]});
    create(wrong, &credit, "nc-total", &total, 403).await;
    create(client, &debit, "nc-total", &total, 400).await;
    let only_fe = app(
        db,
        TENANT,
        A.parse().unwrap(),
        "TEST",
        &["invoices:write", "invoices:read"],
    )
    .await;
    let rotated = app(
        db,
        TENANT,
        A.parse().unwrap(),
        "TEST",
        &["credit-notes:write", "debit-notes:write"],
    )
    .await;
    let before = fiscal_snapshot(db).await;
    for (field, value) in [
        ("referenceCode", json!("03")),
        ("referenceReason", json!("  ")),
        ("referenceReason", json!("x".repeat(181))),
        ("adjustment", Value::Null),
        ("issuerSnapshot", json!({})),
        ("lines", json!([])),
        ("lines", Value::Null),
    ] {
        let mut invalid = total.clone();
        invalid[field] = value;
        create(client, &credit, "invalid", &invalid, 400).await;
    }
    create(&only_fe, &credit, "invalid", &total, 403).await;
    create(
        client,
        &credit.replace("SANDBOX", "PRODUCTION"),
        "invalid",
        &total,
        403,
    )
    .await;
    for (change, code) in [
        (format!("company_id='{B}'"), 404),
        ("environment='PRODUCTION'".into(), 404),
        ("status='REJECTED'".into(), 404),
        (
            "issuer_snapshot=issuer_snapshot || '{\"identificationNumber\":\"3101000002\"}'".into(),
            409,
        ),
        (
            "receiver_snapshot=receiver_snapshot || '{\"identificationNumber\":\"3101000003\"}'"
                .into(),
            409,
        ),
        ("totals='{}'".into(), 409),
    ] {
        exec(
            db,
            &format!("UPDATE fiscal_documents SET {change} WHERE idempotency_key='original-1'"),
        )
        .await;
        create(client, &credit, "invalid", &total, code).await;
        sqlx::query(
            "UPDATE fiscal_documents SET company_id=$1,environment='SANDBOX',status='ACCEPTED',
            issuer_snapshot=$2,receiver_snapshot=$3,totals=$4 WHERE idempotency_key='original-1'",
        )
        .bind(A.parse::<Uuid>().unwrap())
        .bind(&first["issuerSnapshot"])
        .bind(&first["receiverSnapshot"])
        .bind(&first["totals"])
        .execute(db)
        .await
        .unwrap();
    }
    let mut bad_total = total.clone();
    bad_total["lines"][0]["description"] = json!("producto ajeno");
    create(client, &credit, "invalid", &bad_total, 400).await;
    let mut partial = json!({"sourceDocumentId":second["id"],"adjustment":"PARTIAL","referenceCode":"02",
        "referenceReason":"Ajuste expreso parcial","lines":[{"lineNumber":1,"cabysCode":"8313100000100",
        "unitMeasure":"Unid","description":"Ajuste","quantity":"1","unitPrice":"400","taxCode":"01",
        "taxRateCode":"08","taxRate":"13","taxAmount":"52"}]});
    let mut wrong_total = partial.clone();
    wrong_total["adjustment"] = json!("TOTAL");
    create(client, &credit, "invalid", &wrong_total, 400).await;
    for (name, value) in [
        ("lineNumber", json!(2)),
        ("quantity", json!(1)),
        ("taxAmount", json!("55")),
        ("unitMeasure", json!("Kg")),
        ("cabysCode", json!("8313100000101")),
    ] {
        let mut invalid = partial.clone();
        invalid["lines"][0][name] = value;
        create(client, &credit, "invalid", &invalid, 400).await;
    }
    assert_eq!(before, fiscal_snapshot(db).await);
    println!(
        "08-A foreign source, issuer, receiver, environment, permissions, amounts and invalid orders blocked without allocation"
    );
    let nc = create(client, &credit, "nc-total", &total, 201).await;
    assert_eq!(nc["consecutive"], "00100001030000000002");
    submit(db, client, &credit, &nc, "ACCEPTED").await;
    assert_eq!(nc["totals"], first["totals"]);
    create(client, &credit, "duplicate", &total, 409).await;
    let mut nested = total.clone();
    nested["sourceDocumentId"] = nc["id"].clone();
    create(client, &credit, "nested", &nested, 404).await;
    let (p1, replay) = tokio::join!(
        create(client, &credit, "nc-1", &partial, 201),
        create(&rotated, &credit, "nc-1", &partial, 201)
    );
    assert_eq!(p1, replay);
    assert_eq!(p1["consecutive"], "00100001030000000003");
    assert_eq!(p1["totals"]["totalAmount"], "452.00000");
    assert_eq!(p1["sourceFiscalDocumentId"], second["id"]);
    assert_eq!(p1["referenceSnapshot"]["clave"], second["clave"]);
    submit(db, client, &credit, &p1, "ACCEPTED").await;
    partial["lines"][0]["quantity"] = json!("0.5");
    partial["lines"][0]["taxAmount"] = json!("26");
    create(client, &credit, "nc-1", &partial, 409).await;
    let p2 = create(client, &credit, "nc-2", &partial, 201).await;
    assert_ne!(p1["clave"], p2["clave"]);
    assert_eq!(p2["consecutive"], "00100001030000000004");
    assert_eq!(p2["lines"], partial["lines"]);
    assert_eq!(p2["totals"]["totalAmount"], "226.00000");
    submit(db, client, &credit, &p2, "ACCEPTED").await;
    println!(
        "08-B total and two independent partial credits, changed body 409, parallel replay with second credential"
    );
    let mut increase = partial.clone();
    increase["adjustment"] = json!("INCREASE");
    increase["referenceReason"] = json!("Aumento expreso");
    create(client, &credit, "invalid", &increase, 400).await;
    let nd = create(client, &debit, "nd-accept", &increase, 201).await;
    assert_eq!(nd["consecutive"], "00100001020000000001");
    let id = nd["id"].as_str().unwrap();
    let path = format!("{debit}/{id}");
    assert_eq!(nd["type"], "DEBIT_NOTE");
    assert_eq!(nd["totals"]["totalAmount"], "226.00000");
    assert_eq!(nd["referenceSnapshot"]["clave"], second["clave"]);
    let expires = sqlx::query_scalar::<_, String>(
        "SELECT valid_to::text FROM fiscal_signing_certificates
        WHERE company_id=$1 AND environment='SANDBOX' AND status='ACTIVE'",
    )
    .bind(A.parse::<Uuid>().unwrap())
    .fetch_one(db)
    .await
    .unwrap();
    exec(db,&format!("UPDATE fiscal_signing_certificates SET valid_to=timezone('UTC',clock_timestamp())-interval '1 minute'
        WHERE company_id='{A}' AND environment='SANDBOX' AND status='ACTIVE'")).await;
    let expired = fiscal_snapshot(db).await;
    create(client, &debit, "nd-expired", &increase, 422).await;
    expect(
        http(
            client,
            "POST",
            &format!("/api/v1/fiscal-documents/{id}/prepare-xml"),
            "{}",
        )
        .await,
        422,
    );
    expect(
        http(client, "POST", &format!("{path}/submit"), "{}").await,
        409,
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario LIKE 'nd-%'"
        )
        .await,
        0
    );
    assert_eq!(
        expired["fiscal_documents"],
        fiscal_snapshot(db).await["fiscal_documents"]
    );
    sqlx::query("UPDATE fiscal_signing_certificates SET valid_to=$1::text::timestamp WHERE company_id=$2 AND environment='SANDBOX' AND status='ACTIVE'")
        .bind(expires).bind(A.parse::<Uuid>().unwrap()).execute(db).await.unwrap();
    submit(db, client, &debit, &nd, "ACCEPTED").await;
    worker.kill().await.unwrap();
    worker = child(false, true);
    let replay = create(&rotated, &debit, "nd-accept", &increase, 201).await;
    assert_eq!(replay["id"], id);
    assert_eq!(replay["status"], "ACCEPTED");
    assert_eq!(
        expect(
            http(client, "POST", &format!("{path}/submit"), "{}").await,
            202
        )["status"],
        "ACCEPTED"
    );
    expect(
        http(wrong, "GET", &format!("{path}/submission"), "").await,
        403,
    );
    expect(
        http(&rotated, "GET", &format!("{path}/artifacts"), "").await,
        403,
    );
    expect(
        http(
            client,
            "POST",
            &format!("{path}/submission/reconcile"),
            "{}",
        )
        .await,
        409,
    );
    increase["referenceReason"] = json!("Otro incremento");
    let rejected = create(client, &debit, "nd-reject", &increase, 201).await;
    assert_eq!(rejected["consecutive"], "00100001020000000002");
    submit(db, client, &debit, &rejected, "REJECTED").await;
    let rejected_id = rejected["id"].as_str().unwrap();
    let callback = json!({"clave":rejected["clave"]}).to_string();
    for _ in 0..2 {
        assert_eq!(
            expect(
                http(client, "POST", "/api/v1/hacienda/callback", &callback).await,
                200
            )["enqueued"],
            false
        );
    }
    assert_eq!(
        create(client, &debit, "nd-reject", &increase, 201).await["id"],
        rejected_id
    );
    let after = fiscal_snapshot(db).await;
    assert_eq!(
        after["fiscal_documents"].0 - before["fiscal_documents"].0,
        5
    );
    assert_eq!(
        after["fiscal_note_audit"].0 - before["fiscal_note_audit"].0,
        5
    );
    assert_eq!(count(db, "SELECT count(*) FROM fiscal_jobs").await, 7);
    assert_eq!(
        count(db, "SELECT count(*) FROM qx_calls WHERE phase='POST'").await,
        7
    );
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_work WHERE result='ACCEPTED' AND post_count=1 AND query_count=1").await,6);
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_work WHERE result='REJECTED' AND post_count=1 AND query_count=1").await,1);
    for (table, prior) in before {
        if !matches!(
            table.as_str(),
            "audit_logs"
                | "fiscal_documents"
                | "fiscal_sequences"
                | "fiscal_note_audit"
                | "fiscal_idempotency_keys"
                | "fiscal_xml_artifacts"
                | "fiscal_artifacts"
                | "fiscal_submissions"
                | "fiscal_jobs"
                | "fiscal_attempts"
                | "qx_calls"
        ) {
            assert_eq!(after[&table], prior, "unexpected change: {table}");
        }
    }
    println!(
        "08-C expired certificate blocked, ND accepted and rejected, one POST per document, worker restart, no side effects"
    );
    worker.kill().await.unwrap();
}
