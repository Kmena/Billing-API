use super::*;
mod discrepancy;

fn adjustment(invoice: &Value, price: &str, tax: &str) -> Value {
    json!({"sourceDocumentId":invoice["id"],"adjustment":"PARTIAL","referenceCode":"02",
        "referenceReason":"Ajuste sintetico","lines":[{"lineNumber":1,"cabysCode":"8313100000100",
        "unitMeasure":"Unid","description":"Ajuste","quantity":"1","unitPrice":price,"taxCode":"01",
        "taxRateCode":"08","taxRate":"13","taxAmount":tax}]})
}

const EXCEEDED: &str = "CREDIT_NOTE_FISCAL_LIMIT_EXCEEDED";
const INCONSISTENT: &str = "CREDIT_NOTE_HISTORY_INCONSISTENT";

fn id(doc: &Value) -> Uuid {
    doc["id"].as_str().unwrap().parse().unwrap()
}

async fn blocked(db: &PgPool, client: &App, route: &str, key: &str, body: &Value, code: &str) {
    let before = fiscal_snapshot(db).await;
    let error = create(client, route, key, body, 409).await;
    assert_eq!(error["error"]["code"], code);
    assert_eq!(before, fiscal_snapshot(db).await);
    println!("VA {key} 409 {code}, no fiscal changes or simulator calls");
}

async fn review(db: &PgPool, invoice: &Value, expected: &str) {
    let totals:Value=sqlx::query_scalar("SELECT jsonb_agg(jsonb_build_array(d.id,d.clave,d.idempotency_key,d.status,
        d.totals->>'totalAmount',s.status,s.attempt_count,s.reconciliation_attempt_count) ORDER BY d.created_at)
        FROM fiscal_documents d LEFT JOIN fiscal_submissions s ON s.fiscal_document_id=d.id
        WHERE d.source_fiscal_document_id=$1").bind(id(invoice)).fetch_one(db).await.unwrap();
    let sum: String = sqlx::query_scalar(
        "SELECT sum((totals->>'totalAmount')::numeric)::text FROM fiscal_documents
        WHERE type='CREDIT_NOTE' AND source_fiscal_document_id=$1 AND status='ACCEPTED'",
    )
    .bind(id(invoice))
    .fetch_one(db)
    .await
    .unwrap();
    println!(
        "VA FE {} {} {} accepted credit {sum}, {totals}",
        id(invoice),
        invoice["clave"],
        invoice["totals"]["totalAmount"]
    );
    assert_eq!(sum, expected);
}

// Force two independent HTTP sessions to wait inside their creation
// transactions before releasing the company's admission lock.
async fn race(
    db: &PgPool,
    path: &str,
    clients: [&App; 2],
    keys: [&str; 2],
    body: &Value,
) -> [(u16, Value); 2] {
    let mut lock = db.begin().await.unwrap();
    sqlx::query("SELECT id FROM companies WHERE id=$1 FOR UPDATE")
        .bind(A.parse::<Uuid>().unwrap())
        .execute(&mut *lock)
        .await
        .unwrap();
    let text = body.to_string();
    let wait = async {
        for _ in 0..100 {
            let n=count(db,"SELECT count(DISTINCT pid) FROM pg_stat_activity WHERE datname=current_database()
                AND state='active' AND wait_event_type='Lock' AND query LIKE '%FOR UPDATE OF c FOR SHARE OF t,k,a%'").await;
            if n == 2 {
                lock.commit().await.unwrap();
                println!(
                    "VA concurrent admission confirmed by two waiting PostgreSQL sessions {keys:?}"
                );
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("admissions did not overlap");
    };
    let (first, second, _) = tokio::join!(
        keyed(clients[0], "POST", path, &text, keys[0]),
        keyed(clients[1], "POST", path, &text, keys[1]),
        wait
    );
    [first, second]
}

async fn historical(db: &PgPool, note: &Value) {
    // The lab marker is not serialized into the XML. Remove it to exercise
    // the historical representation without altering the original bytes.
    let updated = sqlx::query(
        "UPDATE fiscal_documents SET reference_snapshot=reference_snapshot-'adjustment'
        WHERE id=$1 AND status='ACCEPTED' AND reference_snapshot ? 'adjustment'",
    )
    .bind(id(note))
    .execute(db)
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
}

async fn verify_race(
    db: &PgPool,
    client: &App,
    api: &mut Child,
    credit: &str,
    partial: &Value,
) -> Value {
    let alternate = app(
        db,
        TENANT,
        A.parse().unwrap(),
        "TEST",
        &["credit-notes:write"],
    )
    .await;
    let keys = ["va-race-a", "va-race-b"];
    let before = fiscal_snapshot(db).await;
    let mut replies = race(db, credit, [client, &alternate], keys, partial).await;
    replies.sort_by_key(|r| r.0);
    let [winner, loser] = replies;
    assert_eq!(expect(loser, 409)["error"]["code"], EXCEEDED);
    let nc = expect(winner, 201);
    let winner = nc["idempotencyKey"].as_str().unwrap();
    assert!(keys.contains(&winner));
    let reserved = fiscal_snapshot(db).await;
    for table in [
        "fiscal_documents",
        "fiscal_idempotency_keys",
        "fiscal_note_audit",
    ] {
        assert_eq!(reserved[table].0, before[table].0 + 1);
    }
    let serial = nc["sequenceValue"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    super::super::super::review(
        db,
        A,
        "CREDIT_NOTE",
        (Some(serial), Some(serial), serial + 1, true),
    )
    .await;
    for reply in race(db, credit, [&alternate, client], [winner, winner], partial).await {
        assert_eq!(expect(reply, 201), nc);
    }
    api.kill().await.unwrap();
    *api = child(true, true);
    for _ in 0..100 {
        if TcpStream::connect("127.0.0.1:3000").await.is_ok() {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(create(&alternate, credit, winner, partial, 201).await, nc);
    let mut changed = partial.clone();
    changed["referenceReason"] = json!("Otro motivo");
    blocked(
        db,
        client,
        credit,
        winner,
        &changed,
        "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST",
    )
    .await;
    assert_eq!(reserved, fiscal_snapshot(db).await);
    nc
}
pub(in crate::delivery) async fn verify(
    db: &PgPool,
    base: &str,
    client: &App,
    wrong: &App,
    sale: &Value,
    api: &mut Child,
) {
    let fe = format!("{base}/invoices");
    let credit = format!("{base}/credit-notes");
    let debit = format!("{base}/debit-notes");
    let mut worker = child(false, true);
    let first = create(client, &fe, "qa-fe", sale, 201).await;
    submit(db, client, &fe, &first, "ACCEPTED").await;
    let partial = adjustment(&first, "400", "52");
    let legacy = create(client, &credit, "qa-nc-1", &partial, 201).await;
    submit(db, client, &credit, &legacy, "ACCEPTED").await;
    let another = create(client, &credit, "qa-nc-2", &partial, 201).await;
    submit(db, client, &credit, &another, "ACCEPTED").await;
    review(db, &first, "904.00000").await;
    blocked(db, client, &credit, "qa-nc-3", &partial, EXCEEDED).await;
    let previous = expect(
        http(
            client,
            "GET",
            &format!("{credit}/{}/artifacts", id(&legacy)),
            "",
        )
        .await,
        200,
    );
    historical(db, &legacy).await;
    let over = adjustment(&first, "100.00001", "13");
    blocked(db, client, &credit, "va-excess", &over, EXCEEDED).await;
    let exact = adjustment(&first, "100", "13");
    let nc = create(client, &credit, "va-equal", &exact, 201).await;
    assert_eq!(nc["totals"]["totalAmount"], "113.00000");
    submit(db, client, &credit, &nc, "ACCEPTED").await;
    assert_eq!(
        create(client, &credit, "va-equal", &exact, 201).await["id"],
        nc["id"]
    );
    assert_eq!(
        previous,
        expect(
            http(
                client,
                "GET",
                &format!("{credit}/{}/artifacts", id(&legacy)),
                ""
            )
            .await,
            200
        )
    );
    review(db, &first, "1017.00000").await;

    let second = create(client, &fe, "va-fe-2", sale, 201).await;
    submit(db, client, &fe, &second, "ACCEPTED").await;
    let partial = adjustment(&second, "400", "52");
    let one = create(client, &credit, "va-first", &partial, 201).await;
    submit(db, client, &credit, &one, "ACCEPTED").await;
    let nc = verify_race(db, client, api, &credit, &partial).await;
    blocked(db, client, &credit, "va-reserved", &partial, EXCEEDED).await;
    submit(db, client, &credit, &nc, "ACCEPTED").await;
    review(db, &second, "904.00000").await;
    let mut plus = adjustment(&first, "300", "39");
    plus["adjustment"] = json!("INCREASE");
    let other = create(client, &debit, "va-other", &plus, 201).await;
    submit(db, client, &debit, &other, "ACCEPTED").await;
    blocked(db, client, &credit, "va-wrong-invoice", &partial, EXCEEDED).await;
    plus["sourceDocumentId"] = second["id"].clone();
    let rejected = create(client, &debit, "va-debit-reject", &plus, 201).await;
    submit(db, client, &debit, &rejected, "REJECTED").await;
    blocked(db, client, &credit, "va-rejected-debit", &partial, EXCEEDED).await;
    let nd = create(client, &debit, "va-debit", &plus, 201).await;
    blocked(db, client, &credit, "va-pending-debit", &partial, EXCEEDED).await;
    submit(db, client, &debit, &nd, "ACCEPTED").await;
    historical(db, &nd).await;
    // The original payment and XML are untouched throughout this DB fault.
    sqlx::query(
        "UPDATE fiscal_documents SET reference_snapshot=jsonb_set(reference_snapshot,'{clave}',$2)
        WHERE id=$1",
    )
    .bind(id(&nd))
    .bind(&first["clave"])
    .execute(db)
    .await
    .unwrap();
    blocked(
        db,
        client,
        &credit,
        "va-inconsistent",
        &partial,
        INCONSISTENT,
    )
    .await;
    sqlx::query(
        "UPDATE fiscal_documents SET reference_snapshot=jsonb_set(reference_snapshot,'{clave}',$2)
        WHERE id=$1",
    )
    .bind(id(&nd))
    .bind(&second["clave"])
    .execute(db)
    .await
    .unwrap();
    blocked(
        db,
        client,
        &credit,
        "va-once",
        &adjustment(&second, "400.00001", "52"),
        EXCEEDED,
    )
    .await;
    let nc = create(client, &credit, "va-plus", &partial, 201).await;
    submit(db, client, &credit, &nc, "ACCEPTED").await;
    review(db, &second, "1356.00000").await;

    let third = create(client, &fe, "va-fe-3", sale, 201).await;
    submit(db, client, &fe, &third, "ACCEPTED").await;
    worker.kill().await.unwrap();
    uncertain(db, client, &credit, &third, &first).await;
    discrepancy::verify(db, base, client, wrong, sale).await;
}
// A preexisting unsent credit can exhaust the margin. Move only this
// unsigned fixture into/out of the historical population, never signed data.
async fn pending(db: &PgPool, invoice: &Value) {
    let rows=sqlx::query("UPDATE fiscal_documents SET source_fiscal_document_id=$1,
        reference_snapshot=(reference_snapshot-'adjustment')||jsonb_build_object('clave',$2::text,'issueDate',$3::text)
        WHERE idempotency_key='va-hold' AND status='READY_FOR_XML'")
        .bind(id(invoice)).bind(invoice["clave"].as_str().unwrap()).bind(invoice["issueDate"].as_str().unwrap())
        .execute(db).await.unwrap();
    assert_eq!(rows.rows_affected(), 1);
}

async fn uncertain(db: &PgPool, client: &App, credit: &str, invoice: &Value, other: &Value) {
    let hold = adjustment(other, "200", "26");
    create(client, credit, "va-hold", &hold, 201).await;
    let large = adjustment(invoice, "800", "104");
    let nc = create(client, credit, "va-uncertain-hold", &large, 201).await;
    let small = adjustment(invoice, "200", "26");
    let doc = id(&nc);
    let prepare = format!("/api/v1/fiscal-documents/{doc}/prepare-xml");
    let path = format!("{credit}/{doc}");
    let post = format!("{path}/submit");
    blocked(db, client, credit, "va-before-sign", &small, EXCEEDED).await;
    pending(db, invoice).await;
    assert_eq!(
        expect(http(client, "POST", &prepare, "{}").await, 409)["error"]["code"],
        EXCEEDED
    );
    pending(db, other).await;
    let prepared = expect(http(client, "POST", &prepare, "{}").await, 201);
    pending(db, invoice).await;
    assert_eq!(
        expect(http(client, "POST", &post, "{}").await, 409)["error"]["code"],
        EXCEEDED
    );
    pending(db, other).await;
    expect(http(client, "POST", &post, "{}").await, 202);
    blocked(db, client, credit, "va-queued", &small, EXCEEDED).await;
    pending(db, invoice).await;
    let mut worker = child(false, true);
    until(db,&format!("document_id='{doc}' AND result='REVIEW' AND last_code='ERROR_LOCAL_CHECK' AND post_count=0")).await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='va-uncertain'"
        )
        .await,
        0
    );
    pending(db, other).await;
    let mut reviewer = App {
        id: client.id,
        headers: client.headers.clone(),
    };
    reviewer
        .headers
        .insert("x-review-reason", "VERIFY_RECEIPT".parse().unwrap());
    let reconcile = format!("{path}/submission/reconcile");
    expect(http(&reviewer, "POST", &reconcile, "{}").await, 202);
    until(db,&format!("document_id='{doc}' AND result='REVIEW' AND uncertain AND post_count=1 AND query_count=3")).await;
    expect(
        http(
            client,
            "POST",
            "/api/v1/hacienda/callback",
            &json!({"clave":nc["clave"]}).to_string(),
        )
        .await,
        200,
    );
    blocked(db, client, credit, "va-still-uncertain", &small, EXCEEDED).await;
    // Reconciliation of a possible send must still run, even in excess.
    pending(db, invoice).await;
    expect(http(&reviewer, "POST", &reconcile, "{}").await, 202);
    until(
        db,
        &format!("document_id='{doc}' AND result='REJECTED' AND post_count=1 AND query_count=4"),
    )
    .await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='va-uncertain' AND phase='POST'"
        )
        .await,
        1
    );
    pending(db, other).await;
    let status = expect(
        http(client, "GET", &format!("{path}/submission"), "").await,
        200,
    );
    assert_eq!(status["status"], "REJECTED");
    artifacts(client, &path, &nc, &prepared, &status, "REJECTED").await;
    assert_eq!(
        create(client, credit, "va-uncertain-hold", &large, 201).await["id"],
        nc["id"]
    );
    let replacement = create(client, credit, "va-released", &large, 201).await;
    submit(db, client, credit, &replacement, "ACCEPTED").await;
    review(db, invoice, "904.00000").await;
    worker.kill().await.unwrap();
    println!(
        "VA release after rejection only, history, blocked preparation, admission and worker, one POST and four queries"
    );
}
