use super::*;

async fn change_amount(db: &PgPool, nc: &Value, value: &Value) {
    let rows = sqlx::query("UPDATE fiscal_documents SET lines=$2,totals=$3 WHERE id=$1")
        .bind(id(nc))
        .bind(&value["lines"])
        .bind(&value["totals"])
        .execute(db)
        .await
        .unwrap();
    assert_eq!(rows.rows_affected(), 1);
}

async fn signed(client: &App, path: &str, nc: &Value) -> Value {
    let items = expect(
        http(client, "GET", &format!("{path}/artifacts"), "").await,
        200,
    );
    let artifact = items
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["type"] == "SIGNED_XML")
        .unwrap();
    let aid = artifact["id"].as_str().unwrap();
    let xml = expect(
        http(
            client,
            "GET",
            &format!("{path}/artifacts/{aid}/download"),
            "",
        )
        .await,
        200,
    );
    let bytes = xml.as_str().unwrap();
    assert!(bytes.contains(nc["clave"].as_str().unwrap()) && bytes.contains("SignatureValue"));
    assert!(bytes.contains("<TotalComprobante>904.00000</TotalComprobante>"));
    assert_eq!(format!("{:x}", Sha256::digest(bytes)), artifact["sha256"]);
    xml
}

pub(in crate::delivery) async fn verify(
    db: &PgPool,
    base: &str,
    client: &App,
    wrong: &App,
    sale: &Value,
) {
    let mut worker = child(false, true);
    let fe = format!("{base}/invoices");
    let credit = format!("{base}/credit-notes");
    let invoice = create(client, &fe, "vf-fe", sale, 201).await;
    assert_eq!(invoice["totals"]["totalAmount"], "1017.00000");
    submit(db, client, &fe, &invoice, "ACCEPTED").await;
    let large = adjustment(&invoice, "800", "104");
    let small = adjustment(&invoice, "200", "26");
    let nc = create(client, &credit, "va-uncertain", &large, 201).await;
    let doc = id(&nc);
    let path = format!("{credit}/{doc}");
    let prepared = expect(
        http(
            client,
            "POST",
            &format!("/api/v1/fiscal-documents/{doc}/prepare-xml"),
            "{}",
        )
        .await,
        201,
    );
    let queued = expect(
        http(client, "POST", &format!("{path}/submit"), "{}").await,
        202,
    );
    until(db,&format!("document_id='{doc}' AND result='REVIEW' AND uncertain AND post_count=1 AND query_count=3")).await;
    worker.kill().await.unwrap();
    let bytes = signed(client, &path, &nc).await;
    println!(
        "VF1 invoice {} NC {doc} {} {} signed {} submission {} REVIEW 1 POST 503 and 3 QUERY 404",
        id(&invoice),
        nc["clave"],
        nc["totals"]["totalAmount"],
        prepared["signedXmlSha256"],
        queued["submissionId"]
    );
    blocked(db, client, &credit, "qa-supplement", &small, EXCEEDED).await;
    let damaged = json!({"lines":small["lines"],"totals":{"grossAmount":"200.00000","discountAmount":"0.00000","taxAmount":"26.00000","totalAmount":"226.00000"}});
    change_amount(db, &nc, &damaged).await;
    assert_eq!(bytes, signed(client, &path, &nc).await);
    let balance = adjustment(&invoice, "100", "13");
    blocked(db, client, &credit, "qa-supplement", &small, INCONSISTENT).await;
    blocked(db, client, &credit, "vf-balance", &balance, INCONSISTENT).await;
    assert_eq!(
        create(client, &credit, "va-uncertain", &large, 201).await["id"],
        nc["id"]
    );
    create(wrong, &credit, "va-uncertain", &large, 403).await;
    blocked(
        db,
        client,
        &credit,
        "va-uncertain",
        &small,
        "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST",
    )
    .await;
    println!("VF1 inconsistent amount does not provide additional credit");

    // Advance one companion credit through the three stable checkpoints.
    // Each checkpoint starts with matching records and the same 113 balance.
    change_amount(db, &nc, &nc).await;
    let second = create(client, &credit, "vf-balance", &balance, 201).await;
    let other = id(&second);
    for (route, ok) in [
        (format!("/api/v1/fiscal-documents/{other}/prepare-xml"), 201),
        (format!("{credit}/{other}/submit"), 202),
    ] {
        change_amount(db, &nc, &damaged).await;
        let before = fiscal_snapshot(db).await;
        assert_eq!(
            expect(http(client, "POST", &route, "{}").await, 409)["error"]["code"],
            INCONSISTENT
        );
        assert_eq!(before, fiscal_snapshot(db).await);
        change_amount(db, &nc, &nc).await;
        expect(http(client, "POST", &route, "{}").await, ok);
    }
    change_amount(db, &nc, &damaged).await;
    worker = child(false, true);
    until(db,&format!("document_id='{other}' AND result='REVIEW' AND last_code='ERROR_LOCAL_CHECK' AND post_count=0")).await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='vf-balance'"
        )
        .await,
        0
    );
    println!("VF2 companion {other} blocked before signing, admission and transmission");

    // A missing link to the submitted file cannot release funds.
    let sid = queued["submissionId"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let saved: String =
        sqlx::query_scalar("SELECT signed_xml_storage_key FROM fiscal_submissions WHERE id=$1")
            .bind(sid)
            .fetch_one(db)
            .await
            .unwrap();
    change_amount(db, &nc, &nc).await;
    sqlx::query("UPDATE fiscal_submissions SET signed_xml_storage_key='missing.xml' WHERE id=$1")
        .bind(sid)
        .execute(db)
        .await
        .unwrap();
    blocked(db, client, &credit, "vf-missing", &small, INCONSISTENT).await;
    assert_eq!(
        expect(
            http(client, "GET", &format!("{path}/submission"), "").await,
            200
        )["attemptCount"],
        1
    );
    sqlx::query("UPDATE fiscal_submissions SET signed_xml_storage_key=$2 WHERE id=$1")
        .bind(sid)
        .bind(saved)
        .execute(db)
        .await
        .unwrap();

    // During reconciliation use the original signed document, even if
    // the accounting projection is still out of sync.
    change_amount(db, &nc, &damaged).await;
    let mut reviewer = App {
        id: client.id,
        headers: client.headers.clone(),
    };
    reviewer
        .headers
        .insert("x-review-reason", "VERIFY_RECEIPT".parse().unwrap());
    expect(
        http(
            &reviewer,
            "POST",
            &format!("{path}/submission/reconcile"),
            "{}",
        )
        .await,
        202,
    );
    until(
        db,
        &format!("document_id='{doc}' AND result='REJECTED' AND post_count=1 AND query_count=4"),
    )
    .await;
    let status = expect(
        http(client, "GET", &format!("{path}/submission"), "").await,
        200,
    );
    assert_eq!(status["submissionId"], queued["submissionId"]);
    assert_eq!(bytes, signed(client, &path, &nc).await);
    artifacts(client, &path, &nc, &prepared, &status, "REJECTED").await;
    assert_eq!(count(db,&format!("SELECT count(*) FROM qx_calls c JOIN fiscal_jobs j ON c.job=j.id WHERE j.submission_id='{sid}' AND c.phase='POST'")).await,1);
    println!("VF3 retained identity, original XML and one submission through fourth query");
    worker.kill().await.unwrap();
}
