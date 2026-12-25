#![cfg(feature = "lab")]
mod common;
mod delivery;
mod evidence;
#[path = "evidence/signing.rs"]
mod signing;
mod xml;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use billing_read::emission::{migrate, router};
use common::*;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::BTreeMap;
use tower::ServiceExt;
use uuid::Uuid;

async fn exec(db: &PgPool, sql: &str) {
    sqlx::raw_sql(sql).execute(db).await.unwrap();
}
async fn count(db: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}
async fn snapshot(db: &PgPool) -> BTreeMap<String, (i64, String)> {
    let names: Vec<String> =
        sqlx::query_scalar("SELECT tablename FROM pg_tables WHERE schemaname='public' ORDER BY 1")
            .fetch_all(db)
            .await
            .unwrap();
    let mut tables = BTreeMap::new();
    for name in names {
        assert!(name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'));
        let summary:(i64,String)=sqlx::query_as(&format!("SELECT count(*),encode(sha256(convert_to(coalesce(string_agg(to_jsonb(t)::text,',' ORDER BY to_jsonb(t)::text),''),'UTF8')),'hex') FROM {name} t")).fetch_one(db).await.unwrap();
        tables.insert(name, summary);
    }
    tables
}
type Series = (Option<i64>, Option<i64>, i64, bool);

async fn review(db: &PgPool, company: &str, kind: &str, expected: Series) {
    let observed: Series = sqlx::query_as(
        "SELECT highest,last_assigned,next_value,reconciled FROM fiscal_sequence_review
         WHERE tenant_id=$1 AND company_id=$2 AND environment='SANDBOX'
         AND branch_code='001' AND terminal_code='00001' AND document_type::text=$3",
    )
    .bind(Uuid::parse_str(TENANT).unwrap())
    .bind(Uuid::parse_str(company).unwrap())
    .bind(kind)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(observed, expected);
    println!(
        "VA tenant 1, company {}, SANDBOX 001/00001 {kind}, (highest,last,next,reconciled)={observed:?}",
        if company == B { "B" } else { "A" }
    );
}

async fn unbacked_series(db: &PgPool, buyer: &App, sale: &Value) {
    // The original 03 seed has three unsupported counters. Neither the
    // migrations nor POST may infer a starting balance from those counters.
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_sequence_review
        WHERE highest IS NULL AND last_assigned=6 AND next_value=7 AND NOT reconciled"
        )
        .await,
        3
    );
    let point = format!("/api/v1/companies/{B}/fiscal-documents/SANDBOX/invoices");
    let unsupported = (None, Some(6), 7, false);
    review(db, B, "INVOICE", unsupported).await;
    let before = snapshot(db).await;
    let denied = expect(request(db, buyer, &point, "unbacked", sale).await, 409);
    assert_eq!(denied["error"]["code"], "FISCAL_SEQUENCE_DISCREPANCY");
    review(db, B, "INVOICE", unsupported).await;
    assert_eq!(snapshot(db).await, before);

    // Independent positive control. Only the synthetic fixture sets the
    // three unused series to STAG's representation of a configured start.
    let changed = sqlx::query(
        "UPDATE fiscal_sequences SET last_assigned=NULL
        WHERE tenant_id=$1 AND document_type='INVOICE' AND last_assigned=6
          AND next_value=7 AND (company_id=$2 OR environment='PRODUCTION')",
    )
    .bind(Uuid::parse_str(TENANT).unwrap())
    .bind(Uuid::parse_str(B).unwrap())
    .execute(db)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 3);
    review(db, B, "INVOICE", (None, None, 7, true)).await;
    review(db, A, "INVOICE", (Some(7), Some(7), 8, true)).await;
}

async fn prisma_checkpoint(db: &PgPool, phase: &str) {
    let mut listener = sqlx::postgres::PgListener::connect_with(db).await.unwrap();
    listener.listen("billing_series_done").await.unwrap();
    sqlx::query("SELECT pg_notify('billing_series_read',$1)")
        .bind(phase)
        .execute(db)
        .await
        .unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), listener.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.payload(), "ok");
    println!(
        "VE {phase}: STAG unfiltered series and SQL agree on 11 rows, four scopes and both points"
    );
}

async fn reconciliation(db: &PgPool, buyer: &App, sale: &Value, evidence: &evidence::Evidence) {
    let before = snapshot(db).await;
    assert_eq!(before.len(), 32);
    prisma_checkpoint(db, "before").await;
    migrate(db).await.unwrap();
    evidence.verify(db, "after migration").await;
    prisma_checkpoint(db, "after").await;
    let comparable = snapshot(db).await;
    for (name, row) in before {
        assert_eq!(comparable[&name], row, "{name}");
    }
    let first = snapshot(db).await;
    assert_eq!(first.len(), 39);
    assert_eq!(first["receiver_artifacts"].0, 0);
    assert_eq!(first["_sqlx_migrations"].0, 6);
    migrate(db).await.unwrap();
    evidence.verify(db, "after migration replay").await;
    assert_eq!(first, snapshot(db).await);
    evidence.negatives(db).await;
    unbacked_series(db, buyer, sale).await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_sequence_review WHERE reconciled IS NOT TRUE"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM receiver_sequences WHERE environment='SANDBOX'"
        )
        .await,
        9
    );
    assert_eq!(
        count(db, "SELECT count(*) FROM api_keys WHERE status='REVOKED'").await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_artifacts WHERE type='SIGNED_XML'"
        )
        .await,
        1
    );
    println!("04 SQLx: identical row digests for 32 historical tables and 39 tables after replay");
}

async fn request(db: &PgPool, app: &App, route: &str, key: &str, body: &Value) -> (u16, Value) {
    let uri = if route.starts_with('/') {
        route.to_string()
    } else {
        format!("/api/v1/companies/{A}/fiscal-documents/SANDBOX/{route}")
    };
    let mut req = Request::builder()
        .method(if body.is_null() { "GET" } else { "POST" })
        .uri(uri)
        .body(Body::from(body.to_string()))
        .unwrap();
    *req.headers_mut() = app.headers.clone();
    req.headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    if !key.is_empty() {
        req.headers_mut()
            .insert("idempotency-key", key.parse().unwrap());
    }
    let response = router(db.clone()).oneshot(req).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 1_000_000).await.unwrap();
    let json: Value = serde_json::from_slice(&bytes).expect("JSON response");
    for forbidden in [
        "securityCode",
        "requestHash\"",
        "private-marker",
        "argon2",
        "pkcs12",
        "invoiceXmlBase64",
    ] {
        assert!(!json.to_string().contains(forbidden), "unsafe response");
    }
    (status, json)
}
fn expect(reply: (u16, Value), code: u16) -> Value {
    assert_eq!(
        reply.0, code,
        "code: {} {}",
        reply.1["code"], reply.1["error"]["code"]
    );
    reply.1
}

async fn fiscal_snapshot(db: &PgPool) -> BTreeMap<String, (i64, String)> {
    let mut tables = snapshot(db).await;
    // Replays and permission checks append SECURITY events. Keep fiscal
    // events and every other table in the before/after comparison.
    let audits=sqlx::query_as("SELECT count(*),encode(sha256(convert_to(coalesce(string_agg(to_jsonb(a)::text,',' ORDER BY id),''),'UTF8')),'hex')
        FROM audit_logs a WHERE event_class IS DISTINCT FROM 'SECURITY'")
        .fetch_one(db).await.unwrap();
    tables.insert("audit_logs".into(), audits);
    tables
}

async fn historical_replays(db: &PgPool, rotated: &App) {
    let reader = app(db, TENANT, A.parse().unwrap(), "TEST", &["invoices:read"]).await;
    let cases: Vec<Value> = serde_json::from_str(&std::env::var("QX_VB").unwrap()).unwrap();
    assert_eq!(cases.len(), 2);
    for case in cases {
        let route = case["route"].as_str().unwrap();
        let key = case["idempotencyKey"].as_str().unwrap();
        let order = &case["order"];
        let before = fiscal_snapshot(db).await;
        let security = "SELECT count(*) FROM audit_logs WHERE event_class='SECURITY'";
        let events = count(db, security).await;
        let reply = expect(request(db, rotated, route, key, order).await, 201);
        for field in [
            "id",
            "clave",
            "consecutive",
            "sourceFiscalDocumentId",
            "referenceSnapshot",
            "idempotencyKey",
        ] {
            assert_eq!(reply[field], case[field], "{route} {field}");
        }
        let stored:String=sqlx::query_scalar(
            "SELECT k.request_hash FROM fiscal_idempotency_keys k
             JOIN fiscal_documents d ON d.id=k.fiscal_document_id JOIN api_keys a ON a.id=k.api_key_id
             WHERE d.id=$1 AND k.request_hash=d.request_hash AND a.status='REVOKED' AND a.id<>$2")
            .bind(Uuid::parse_str(reply["id"].as_str().unwrap()).unwrap()).bind(rotated.id)
            .fetch_one(db).await.unwrap();
        assert_eq!(case["requestHash"], stored);
        let mut changed = order.clone();
        if route == "credit-notes" {
            assert_eq!(reply["sourceFiscalDocumentId"], order["sourceDocumentId"]);
            assert_eq!(
                reply["referenceSnapshot"]["reason"],
                order["referenceReason"]
            );
            changed["referenceReason"] = json!("Otro motivo");
            let mut dto = order.clone();
            dto["reason"] = dto
                .as_object_mut()
                .unwrap()
                .remove("referenceReason")
                .unwrap();
            assert_eq!(
                expect(request(db, rotated, route, key, &dto).await, 201),
                reply
            );
            dto["referenceReason"] = json!("Conflicting reason");
            expect(request(db, rotated, route, key, &dto).await, 400);
        } else {
            assert_eq!(
                order["issuancePoint"],
                json!({"branchCode":"045","terminalCode":"00321"})
            );
            assert_eq!(reply["consecutive"], "00100001010000000006");
            changed["receiver"]["name"] = json!("Otro receptor");
        }
        let conflict = expect(request(db, rotated, route, key, &changed).await, 409);
        assert_eq!(
            conflict["error"]["code"],
            "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"
        );
        assert_eq!(fiscal_snapshot(db).await, before);
        let authorized = if route == "credit-notes" { 2 } else { 1 };
        assert_eq!(count(db, security).await, events + authorized);
        expect(request(db, &reader, route, key, order).await, 403);
        assert_eq!(fiscal_snapshot(db).await, before);
        assert_eq!(count(db, security).await, events + authorized + 1);
        println!(
            "VB {route} STAG replay 201, same identity, reference, hash and SQL state, changed 409, read-only 403"
        );
    }
}

async fn decimal_evidence(db: &PgPool, authorized: &App, sale: &Value) {
    const ROUTE: &str = "identity-by-fiscal-evidence";
    const VERSION: &str = "fiscal-payload-equivalence.v1";
    let cases: Vec<Value> = serde_json::from_str(&std::env::var("QX_VC").unwrap()).unwrap();
    assert_eq!(cases.len(), 2);
    let before = fiscal_snapshot(db).await;
    let forms = ["00000000000002.5", "2.5"];
    for (case, stored) in cases.iter().zip(forms) {
        let id = Uuid::parse_str(case["id"].as_str().unwrap()).unwrap();
        let key = case["idempotencyKey"].as_str().unwrap();
        let hash = case["requestHash"].as_str().unwrap();
        let (quantity, total): (String, String) = sqlx::query_as(
            "SELECT lines#>>'{0,quantity}',totals->>'totalAmount' FROM fiscal_documents
             WHERE id=$1 AND request_hash=$2 AND idempotency_key=$3",
        )
        .bind(id)
        .bind(hash)
        .bind(key)
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(quantity, stored);
        assert_eq!(total, "1017.00000");
        let evidence = |quantity: &str| {
            let mut payload = sale.clone();
            payload["lines"][0]["quantity"] = json!(quantity);
            json!({"operation":"fiscal-document.create.invoice","idempotencyKey":key,
                "equivalenceContractVersion":VERSION,"fiscalPayload":payload})
        };
        let check_identity = |reply: &Value| {
            assert_eq!(reply["fiscalDocumentId"], case["id"]);
            assert_eq!(reply["clave"], case["clave"]);
            assert_eq!(reply["consecutive"], case["consecutive"]);
        };
        for input in forms {
            let reply = expect(
                request(db, authorized, ROUTE, "", &evidence(input)).await,
                200,
            );
            check_identity(&reply);
            assert_eq!(reply["fiscalPayloadEquivalent"], true);
            assert_eq!(reply["equivalenceContractVersion"], VERSION);
            println!(
                "VC stored {stored}, received {input}, equivalent 200, same identity, total {total}"
            );
        }
        let lookup = format!(
            "identity-by-idempotency?idempotencyKey={key}&operation=fiscal-document.create.invoice&requestHash={hash}"
        );
        let reply = expect(
            request(db, authorized, &lookup, "", &Value::Null).await,
            200,
        );
        check_identity(&reply);
        assert_eq!(reply["requestHashVerified"], true);
        let different = expect(
            request(db, authorized, ROUTE, "", &evidence("2.50001")).await,
            404,
        );
        assert_eq!(different["error"]["code"], "FISCAL_IDENTITY_NOT_FOUND");
        for invalid in ["2.500000", "000010000000000000", "2e1", ".5"] {
            let error = expect(
                request(db, authorized, ROUTE, "", &evidence(invalid)).await,
                400,
            );
            assert_eq!(error["error"]["code"], "FISCAL_PAYLOAD_EVIDENCE_INVALID");
        }
        // Evidence is canonical, the idempotent write still binds the literal command.
        let mut changed = case["order"].clone();
        let route = case["route"].as_str().unwrap();
        changed["lines"][0]["quantity"] = json!(if stored == forms[0] {
            forms[1]
        } else {
            forms[0]
        });
        let conflict = expect(request(db, authorized, route, key, &changed).await, 409);
        assert_eq!(
            conflict["error"]["code"],
            "IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"
        );
        assert_eq!(fiscal_snapshot(db).await, before);

        let update = "UPDATE fiscal_documents SET lines=jsonb_set(lines,'{0,quantity}',to_jsonb($2::text)) WHERE id=$1";
        sqlx::query(update)
            .bind(id)
            .bind("2.500000")
            .execute(db)
            .await
            .unwrap();
        let damaged = fiscal_snapshot(db).await;
        let error = expect(
            request(db, authorized, ROUTE, "", &evidence(stored)).await,
            409,
        );
        assert_eq!(
            error["error"]["code"],
            "FISCAL_IDENTITY_EVIDENCE_INTEGRITY_ERROR"
        );
        assert_eq!(fiscal_snapshot(db).await, damaged);
        sqlx::query(update)
            .bind(id)
            .bind(stored)
            .execute(db)
            .await
            .unwrap();
        assert_eq!(fiscal_snapshot(db).await, before);
    }
    println!(
        "VC hash 200, mismatch 404, invalid 400, corrupt 409, changed write 409, fiscal state intact"
    );
}

#[tokio::test]
async fn emission() {
    let db = connect(5).await;
    if let Ok(note) = std::env::var("QX_VC_NOTE") {
        signing::preparation::probe(&db, note.parse().unwrap()).await;
        db.close().await;
        return;
    }
    exec(&db, include_str!("legacy.sql")).await;
    let evidence = evidence::Evidence::seed(&db).await;
    let scopes = [
        "invoices:read",
        "invoices:write",
        "credit-notes:write",
        "debit-notes:write",
        "credit-notes:read",
        "debit-notes:read",
        "receiver-messages:read",
        "receiver-messages:write",
    ];
    let mut first = app(&db, TENANT, A.parse().unwrap(), "TEST", &scopes).await;
    let rotated = app(&db, TENANT, A.parse().unwrap(), "TEST", &scopes).await;
    let wrong = app(&db, TENANT, B.parse().unwrap(), "TEST", &scopes).await;
    let sale: Value = serde_json::from_str(&std::env::var("QX_BODY").unwrap()).unwrap();
    if std::env::var("QX_DELIVERY").as_deref() == Ok("true") {
        migrate(&db).await.unwrap();
        delivery::check(&db, &rotated, &wrong, &sale).await;
        return;
    }
    reconciliation(&db, &wrong, &sale, &evidence).await;
    historical_replays(&db, &rotated).await;
    decimal_evidence(&db, &rotated, &sale).await;
    first.headers.insert(
        "x-fiscal-payload-contract-version",
        "fiscal-payload-equivalence.v1".parse().unwrap(),
    );
    first.headers.insert(
        "x-fiscal-payload-hash",
        std::env::var("QX_EVIDENCE").unwrap().parse().unwrap(),
    );
    let old = expect(
        request(&db, &first, "invoices", "historical", &sale).await,
        201,
    );
    assert_eq!(old["id"], std::env::var("QX_ID").unwrap());
    let independent = connect(2).await;
    let (one, two) = tokio::join!(
        request(&db, &first, "invoices", "sale", &sale),
        request(&independent, &rotated, "invoices", "sale", &sale)
    );
    let doc = expect(one, 201);
    assert_eq!(doc, expect(two, 201));
    assert_eq!(doc["sequenceValue"], "8");
    assert_eq!(doc["totals"]["totalAmount"], "1017.00000");
    assert_eq!(doc["consecutive"], "00100001010000000008");
    assert_eq!(doc["clave"].as_str().unwrap().len(), 50);
    expect(request(&db, &wrong, "invoices", "sale", &sale).await, 403);
    sqlx::query("UPDATE api_keys SET status='REVOKED',revoked_at=now() WHERE id=$1")
        .bind(first.id)
        .execute(&db)
        .await
        .unwrap();
    expect(request(&db, &first, "invoices", "sale", &sale).await, 401);
    expect(request(&db, &rotated, "invoices", "sale", &sale).await, 201);
    println!("04 A/B: same FE across independent pools, historic replay, revoked and rotated keys");
    recovery(&db, &rotated, &wrong, &sale, &doc).await;
    rollback(&db, &rotated, &sale).await;
    terms(&db, &rotated, &sale).await;
    notes(&db, &rotated, &sale).await;
    messages(&db, &independent, &rotated, &wrong).await;
    let other_company = format!("/api/v1/companies/{B}/fiscal-documents/SANDBOX/invoices");
    let separate = expect(
        request(&db, &wrong, &other_company, "sale", &sale).await,
        201,
    );
    assert_eq!(separate["companyId"], B);
    assert_ne!(separate["id"], doc["id"]);
    assert_eq!(separate["sequenceValue"], "7");
    review(&db, B, "INVOICE", (Some(7), Some(7), 8, true)).await;
    xml::check(&db, &rotated, &wrong, &sale).await;
    signing::check(&db, &rotated, &wrong).await;
    let populated = snapshot(&db).await;
    migrate(&db).await.unwrap();
    evidence.verify(&db, "populated migration replay").await;
    prisma_checkpoint(&db, "final").await;
    evidence.cleanup();
    assert_eq!(populated, snapshot(&db).await);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM fiscal_sequence_review WHERE reconciled IS NOT TRUE"
        )
        .await,
        0
    );
    assert_eq!(count(&db, "SELECT count(*) FROM fiscal_attempts").await, 0);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM fiscal_submissions WHERE status='REQUESTED' AND attempt_count=0"
        )
        .await,
        1
    );
    assert_eq!(count(&db,"SELECT count(*) FROM fiscal_documents WHERE substring(clave,22,20)<>consecutive OR substr(clave,4,6)<>to_char(issue_date-interval '6 hours','DDMMYY')").await,0);
    for (table, (n, _)) in populated {
        println!("{table}: {n}");
    }
    independent.close().await;
    db.close().await;
}

async fn recovery(db: &PgPool, authorized: &App, wrong: &App, sale: &Value, doc: &Value) {
    let hash = std::env::var("QX_REQUEST").unwrap();
    let identity = |key: &str, hash: &str| {
        format!(
            "identity-by-idempotency?idempotencyKey={key}&operation=fiscal-document.create.invoice&requestHash={hash}"
        )
    };
    let proof = |key: &str, body: &Value| json!({"operation":"fiscal-document.create.invoice","idempotencyKey":key,"equivalenceContractVersion":"fiscal-payload-equivalence.v1","fiscalPayload":body});
    let changed = {
        let mut c = sale.clone();
        c["receiver"]["name"] = json!("Other");
        c
    };
    expect(
        request(db, authorized, "invoices", "sale", &changed).await,
        409,
    );
    expect(request(db, authorized, "invoices", "", sale).await, 400);
    expect(
        request(
            db,
            authorized,
            &identity("missing", &hash),
            "",
            &Value::Null,
        )
        .await,
        404,
    );
    expect(
        request(
            db,
            authorized,
            &identity("sale", &"0".repeat(64)),
            "",
            &Value::Null,
        )
        .await,
        404,
    );
    expect(
        request(db, wrong, &identity("sale", &hash), "", &Value::Null).await,
        403,
    );
    expect(
        request(
            db,
            authorized,
            "identity-by-fiscal-evidence",
            "",
            &proof("sale", &changed),
        )
        .await,
        404,
    );
    exec(
        db,
        "UPDATE fiscal_signing_certificates SET valid_to=now()-interval '1 second'",
    )
    .await;
    expect(
        request(db, authorized, "invoices", "blocked", sale).await,
        422,
    );
    assert_eq!(
        doc["id"],
        expect(request(db, authorized, "invoices", "sale", sale).await, 201)["id"]
    );
    let mut equivalent = sale.clone();
    equivalent["lines"][0]["quantity"] = json!("2.50000");
    equivalent.sort_all_objects();
    for (key, id) in [
        ("sale", doc["id"].clone()),
        ("historical", json!(std::env::var("QX_ID").unwrap())),
    ] {
        let stored = expect(
            request(
                db,
                authorized,
                &identity(key, &hash.to_uppercase()),
                "",
                &Value::Null,
            )
            .await,
            200,
        );
        assert_eq!(stored["requestHashVerified"], true);
        assert_eq!(stored["fiscalDocumentId"], id);
        let stored = expect(
            request(
                db,
                authorized,
                "identity-by-fiscal-evidence",
                "",
                &proof(key, &equivalent),
            )
            .await,
            200,
        );
        assert_eq!(stored["fiscalPayloadEquivalent"], true);
        assert_eq!(stored["fiscalDocumentId"], id);
    }
    exec(
        db,
        "UPDATE fiscal_signing_certificates SET valid_to=now()+interval '1 day';
        UPDATE fiscal_idempotency_keys SET request_hash=repeat('0',64) WHERE key='sale'",
    )
    .await;
    expect(
        request(
            db,
            authorized,
            "identity-by-fiscal-evidence",
            "",
            &proof("sale", sale),
        )
        .await,
        409,
    );
    sqlx::query("UPDATE fiscal_idempotency_keys SET request_hash=$1 WHERE key='sale'")
        .bind(hash)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(count(db, "SELECT count(*) FROM fiscal_documents").await, 5);
    assert_eq!(
        count(db, "SELECT count(*) FROM fiscal_idempotency_keys").await,
        5
    );
    println!(
        "04 B/C: conflict, safe recovery by both proofs after certificate expiration and integrity check"
    );
}

async fn rollback(db: &PgPool, authorized: &App, sale: &Value) {
    exec(
        db,
        "ALTER TABLE fiscal_idempotency_keys ADD CONSTRAINT fail_test CHECK(key <> 'rollback')",
    )
    .await;
    let before = snapshot(db).await;
    expect(
        request(db, authorized, "invoices", "rollback", sale).await,
        503,
    );
    assert_eq!(before, snapshot(db).await);
    exec(
        db,
        "ALTER TABLE fiscal_idempotency_keys DROP CONSTRAINT fail_test;
        UPDATE fiscal_sequences SET next_value=8,last_assigned=7 WHERE last_assigned=8",
    )
    .await;
    review(db, A, "INVOICE", (Some(8), Some(7), 8, false)).await;
    let regressed = snapshot(db).await;
    expect(
        request(db, authorized, "invoices", "rollback", sale).await,
        409,
    );
    assert_eq!(regressed, snapshot(db).await);
    review(db, A, "INVOICE", (Some(8), Some(7), 8, false)).await;
    exec(
        db,
        "UPDATE fiscal_sequences SET next_value=9,last_assigned=8 WHERE last_assigned=7",
    )
    .await;
    review(db, A, "INVOICE", (Some(8), Some(8), 9, true)).await;
    let (a, b) = tokio::join!(
        request(db, authorized, "invoices", "rollback", sale),
        request(db, authorized, "invoices", "another", sale)
    );
    let (a, b) = (expect(a, 201), expect(b, 201));
    assert_ne!(a["id"], b["id"]);
    assert_ne!(a["consecutive"], b["consecutive"]);
    assert_ne!(a["clave"], b["clave"]);
    let mut numbers = [
        a["sequenceValue"].as_str().unwrap(),
        b["sequenceValue"].as_str().unwrap(),
    ];
    numbers.sort();
    assert_eq!(numbers, ["10", "9"]);
    println!(
        "04 A: forced failure after insert rolls back all tables, regression blocked, two sales at 9 and 10"
    );
}

async fn terms(db: &PgPool, authorized: &App, sale: &Value) {
    let mut credit = sale.clone();
    credit.as_object_mut().unwrap().remove("paymentMethod");
    credit["saleCondition"] = json!("02");
    credit["creditTermDays"] = json!(30);
    credit["currency"] = json!("USD");
    credit["exchangeRate"] = json!("520.12345");
    credit["issuancePoint"] = json!({"branchCode":"045","terminalCode":"00321"});
    credit["lines"] = json!([{"lineNumber":1,"cabysCode":"8313100000100","description":"Rounding","unitMeasure":"Unid","quantity":"1.5","unitPrice":"10.00001","taxCode":"01","taxRateCode":"10","taxRate":"0","taxAmount":"0"}]);
    let mut invalid = credit.clone();
    invalid["paymentMethod"] = json!("01");
    expect(
        request(db, authorized, "invoices", "credit", &invalid).await,
        400,
    );
    invalid = credit.clone();
    invalid["exchangeRate"] = json!("5.123456");
    expect(
        request(db, authorized, "invoices", "credit", &invalid).await,
        400,
    );
    invalid = sale.clone();
    invalid["lines"][0]["taxAmount"] = json!("100");
    expect(
        request(db, authorized, "invoices", "credit", &invalid).await,
        400,
    );
    let valid = expect(
        request(db, authorized, "invoices", "credit", &credit).await,
        201,
    );
    assert_eq!(valid["consecutive"], "04500321010000000001");
    assert_eq!(valid["totals"]["totalAmount"], "15.00002");
    assert_eq!(valid["creditTermDays"], 30);
    assert_eq!(valid["paymentMethod"], Value::Null);
    assert_eq!(valid["exchangeRate"], "520.12345");
    let mut public = sale.clone();
    public["companyId"] = json!(A);
    public["environment"] = json!("SANDBOX");
    let short = expect(
        request(db, authorized, "/api/v1/invoices", "sale", &public).await,
        201,
    );
    assert_eq!(short["sequenceValue"], "8");
    println!(
        "04 C: CRC, USD, terms, exact discount, 5-place rounding, alternative point, short route"
    );
}

async fn notes(db: &PgPool, authorized: &App, sale: &Value) {
    let order = json!({"sourceDocumentId":std::env::var("QX_ID").unwrap(),"referenceCode":"01","referenceReason":"Prueba de laboratorio"});
    expect(
        request(db, authorized, "credit-notes", "sale", &order).await,
        404,
    );
    exec(
        db,
        "UPDATE fiscal_documents SET status='ACCEPTED' WHERE idempotency_key='historical'",
    )
    .await;
    let mut debit = order.clone();
    debit["lines"] = sale["lines"].clone();
    let (credit, debit) = tokio::join!(
        request(db, authorized, "credit-notes", "sale", &order),
        request(db, authorized, "debit-notes", "sale", &debit)
    );
    let credit = expect(credit, 201);
    let debit = expect(debit, 201);
    for (doc, kind, n) in [(&credit, "03", 2), (&debit, "02", 1)] {
        assert_eq!(doc["consecutive"], format!("00100001{kind}{n:010}"));
        assert_eq!(doc["sourceFiscalDocumentId"], order["sourceDocumentId"]);
        assert_eq!(doc["referenceSnapshot"]["code"], "01");
        assert_eq!(doc["totals"]["totalAmount"], "1017.00000");
    }
    let replay = expect(
        request(db, authorized, "credit-notes", "sale", &order).await,
        201,
    );
    assert_eq!(replay["id"], credit["id"]);
    expect(
        request(db, authorized, "credit-notes", "duplicate", &order).await,
        409,
    );
    assert_eq!(count(db, "SELECT count(*) FROM fiscal_note_audit").await, 3);
    println!("04 A: accepted source, FE/NC/ND same key separated by operation, note audit");
}

fn message(decision: &str, n: u32) -> Value {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let key = format!("5060101260031010000020010000101{n:010}100000001");
    let ns = "https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4";
    let fe = format!(
        r#"<FacturaElectronica xmlns="{ns}/facturaElectronica"><Clave>{key}</Clave>
        <Emisor><Identificacion><Tipo>02</Tipo><Numero>3101000002</Numero></Identificacion></Emisor>
        <Receptor><Identificacion><Tipo>02</Tipo><Numero>3101000001</Numero></Identificacion></Receptor>
        <ResumenFactura><TotalImpuesto>13</TotalImpuesto><TotalComprobante>113.00000</TotalComprobante></ResumenFactura></FacturaElectronica>"#
    );
    let mh = format!(
        r#"<MensajeHacienda xmlns="{ns}/mensajeHacienda"><Clave>{key}</Clave>
        <NumeroCedulaEmisor>003101000002</NumeroCedulaEmisor><NumeroCedulaReceptor>003101000001</NumeroCedulaReceptor>
        <Mensaje>1</Mensaje><MontoTotalImpuesto>13.00000</MontoTotalImpuesto><TotalFactura>113</TotalFactura></MensajeHacienda>"#
    );
    let original = match n {
        1..=3 | 11..=14 => std::env::var(format!("QX_INVOICE_{n}")).unwrap(),
        _ => STANDARD.encode(fe),
    };
    let mut order = json!({"invoiceXmlBase64":original,"invoiceAcceptanceXmlBase64":STANDARD.encode(mh),
        "decision":decision,"authorizationId":format!("authorization-{n}")});
    if decision != "ACCEPT" {
        order["reason"] = json!("Entrega incompleta");
    }
    order
}

async fn receiver_counter(db: &PgPool, authorized: &App, highest: Option<i64>) {
    let kind = "RECEIVER_ACCEPT";
    let original = if highest.is_some() {
        (Some(1), Some(1), 2, true)
    } else {
        (None, None, 1, true)
    };
    let invalid = if highest.is_some() {
        (Some(1), None, 1, false)
    } else {
        (None, Some(6), 7, false)
    };
    let original_state = snapshot(db).await;
    review(db, A, kind, original).await;
    let set = "UPDATE receiver_sequences SET last_assigned=$1,next_value=$2
        WHERE company_id=$3 AND environment='SANDBOX' AND branch_code='001'
          AND terminal_code='00001' AND document_type='RECEIVER_ACCEPT'";
    let company = Uuid::parse_str(A).unwrap();
    sqlx::query(set)
        .bind(invalid.1)
        .bind(invalid.2)
        .bind(company)
        .execute(db)
        .await
        .unwrap();
    review(db, A, kind, invalid).await;
    let before = snapshot(db).await;
    let reply = expect(
        request(
            db,
            authorized,
            "receiver-messages",
            &Uuid::new_v4().to_string(),
            &message("ACCEPT", 9),
        )
        .await,
        409,
    );
    assert_eq!(reply["code"], "FISCAL_SEQUENCE_DISCREPANCY");
    review(db, A, kind, invalid).await;
    assert_eq!(snapshot(db).await, before);
    sqlx::query(set)
        .bind(original.1)
        .bind(original.2)
        .bind(company)
        .execute(db)
        .await
        .unwrap();
    review(db, A, kind, original).await;
    assert_eq!(snapshot(db).await, original_state);
}

async fn provisioning(db: &PgPool, authorized: &App) {
    // Remove one unused series in this fixture to check fail-closed access
    // and repeat provisioning without altering the eight other series.
    let sql = "SELECT id FROM receiver_sequences WHERE company_id=$1 AND branch_code='001'
          AND terminal_code='00001' AND document_type='RECEIVER_ACCEPT' AND environment='SANDBOX'";
    let company = Uuid::parse_str(A).unwrap();
    let id: Uuid = sqlx::query_scalar(sql)
        .bind(company)
        .fetch_one(db)
        .await
        .unwrap();
    let other = "SELECT to_jsonb(r) FROM receiver_sequences r WHERE id<>$1 ORDER BY id";
    let rows: Vec<Value> = sqlx::query_scalar(other)
        .bind(id)
        .fetch_all(db)
        .await
        .unwrap();
    assert_eq!(rows.len(), 8);
    sqlx::query("DELETE FROM receiver_sequences WHERE id=$1 AND last_assigned IS NULL")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    let before = fiscal_snapshot(db).await;
    let error = expect(
        request(
            db,
            authorized,
            "receiver-messages",
            &Uuid::new_v4().to_string(),
            &message("ACCEPT", 9),
        )
        .await,
        422,
    );
    assert_eq!(error["code"], "FISCAL_ISSUANCE_BLOCKED");
    assert_eq!(fiscal_snapshot(db).await, before);
    migrate(db).await.unwrap();
    let restored: Uuid = sqlx::query_scalar(sql)
        .bind(company)
        .fetch_one(db)
        .await
        .unwrap();
    assert_ne!(restored, id);
    assert_eq!(
        sqlx::query_scalar::<_, Value>(other)
            .bind(restored)
            .fetch_all(db)
            .await
            .unwrap(),
        rows
    );
    assert_eq!(
        count(db, "SELECT count(*) FROM receiver_sequences").await,
        9
    );
    println!("VE missing MR 422, provisioning restored only the unused series");
}

async fn messages(db: &PgPool, independent: &PgPool, authorized: &App, wrong: &App) {
    let route = "receiver-messages";
    let only_fe = app(db, TENANT, A.parse().unwrap(), "TEST", &["invoices:write"]).await;
    let total = message("ACCEPT", 1);
    let next = "SELECT sum(next_value)::bigint FROM fiscal_sequences WHERE document_type='INVOICE'";
    let before = count(db, next).await;
    let previous = snapshot(db).await;
    provisioning(db, authorized).await;
    receiver_counter(db, authorized, None).await;
    let key = Uuid::new_v4().to_string();
    let another = Uuid::new_v4().to_string();
    expect(request(db, &only_fe, route, &key, &total).await, 403);
    exec(
        db,
        "ALTER TABLE fiscal_jobs ADD CONSTRAINT fail_message CHECK(phase<>'PREPARE_MR')",
    )
    .await;
    let before_job = snapshot(db).await;
    expect(request(db, authorized, route, &key, &total).await, 503);
    assert_eq!(before_job, snapshot(db).await);
    exec(db, "ALTER TABLE fiscal_jobs DROP CONSTRAINT fail_message").await;
    let wrong_target = format!("/api/v1/companies/{B}/fiscal-documents/SANDBOX/{route}");
    expect(request(db, wrong, &wrong_target, &key, &total).await, 422);
    let mut ambiguous = total.clone();
    use base64::{Engine, engine::general_purpose::STANDARD};
    let xml = String::from_utf8(
        STANDARD
            .decode(total["invoiceXmlBase64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    ambiguous["invoiceXmlBase64"] =
        json!(STANDARD.encode(xml.replace("<Receptor>", "<Receptor/><Receptor>")));
    expect(request(db, authorized, route, &key, &ambiguous).await, 422);
    let mut invalid = total.clone();
    invalid["decision"] = json!("REJECT");
    expect(request(db, authorized, route, &key, &invalid).await, 422);
    invalid = total.clone();
    invalid["invoiceAcceptanceXmlBase64"] =
        message("ACCEPT", 2)["invoiceAcceptanceXmlBase64"].clone();
    expect(request(db, authorized, route, &key, &invalid).await, 422);
    let (x, y) = tokio::join!(
        request(db, authorized, route, &key, &total),
        request(independent, authorized, route, &another, &total)
    );
    assert!(
        matches!((x.0, y.0), (200, 202) | (202, 200)),
        "MR {}, {}",
        x.0,
        y.0
    );
    assert_eq!(x.1, y.1);
    assert_eq!(x.1["receiverSequence"], "00100001050000000001");
    receiver_counter(db, authorized, Some(1)).await;
    assert_eq!(
        x.1["invoiceKey"],
        "50601012600310100000200100001010000000001100000001"
    );
    let status = format!("{route}/{}", x.1["operationId"].as_str().unwrap());
    assert_eq!(
        expect(
            request(db, authorized, &status, "", &Value::Null).await,
            200
        ),
        x.1
    );
    expect(request(db, wrong, &status, "", &Value::Null).await, 403);
    expect(request(db, &only_fe, &status, "", &Value::Null).await, 403);
    let rotated = app(
        db,
        TENANT,
        A.parse().unwrap(),
        "TEST",
        &["receiver-messages:write"],
    )
    .await;
    expect(request(db, &rotated, &status, "", &Value::Null).await, 403);
    for k in [&key, &another] {
        assert_eq!(
            expect(request(db, &rotated, route, k, &total).await, 200),
            x.1
        );
        expect(
            request(db, &rotated, route, k, &message("PARTIAL", 1)).await,
            409,
        );
    }
    expect(
        request(
            db,
            authorized,
            route,
            &Uuid::new_v4().to_string(),
            &message("REJECT", 1),
        )
        .await,
        409,
    );
    for (n, decision, code) in [(2, "PARTIAL", "06"), (3, "REJECT", "07")] {
        let key = Uuid::new_v4().to_string();
        let mut order = message(decision, n);
        if n == 2 {
            order["activityCode"] = json!("123456");
            order["taxCondition"] = json!("02");
            order["taxToCredit"] = json!("10.12345");
            order["applicableExpense"] = json!("90.50000");
            order["reason"] = json!("Entrega parcial de azúcar & café");
        }
        let msg = expect(request(db, authorized, route, &key, &order).await, 202);
        assert_eq!(msg["receiverSequence"], format!("00100001{code}0000000001"));
        assert_eq!(msg["decision"], decision);
        assert_eq!(msg["haciendaStatus"], "UNKNOWN");
        assert_eq!(msg["deliveryStatus"], "QUEUED");
        assert_eq!(
            msg,
            expect(
                request(independent, &rotated, route, &key, &order).await,
                200
            )
        );
    }
    let p = message("PARTIAL", 4);
    let r = message("REJECT", 4);
    let (k1, k2) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let (x, y) = tokio::join!(
        request(db, authorized, route, &k1, &p),
        request(independent, authorized, route, &k2, &r)
    );
    assert!(matches!((x.0, y.0), (409, 202) | (202, 409)));
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM receiver_messages WHERE total=113 AND tax=13"
        )
        .await,
        4
    );
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_jobs WHERE phase='PREPARE_MR' AND owner_id IS NULL AND lease_version=0").await,4);
    assert_eq!(count(db, next).await, before);
    assert_eq!(
        snapshot(db).await["fiscal_sequences"],
        previous["fiscal_sequences"]
    );
    println!(
        "04 D: 05,06,07; duplicate, incompatible race, rotated key, no FE allocations, 4 messages and 4 durable intents"
    );
}
