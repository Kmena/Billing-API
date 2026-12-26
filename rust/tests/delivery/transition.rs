use super::*;
mod batch;
mod health;
use billing_read::emission::delivery::policy;
use sha2::{Digest, Sha256};

const FE: &str =
    "/api/v1/companies/aaaaaaaa-0000-4000-a000-000000000001/fiscal-documents/SANDBOX/invoices";

fn service(api: bool, company: &str) -> Child {
    let role = if api { "api" } else { "worker" };
    let url = env::var("QX_TEST_DB").unwrap();
    command(api, true)
        .env("BILLING_STAG_ALLOWED_COMPANY_ID", company)
        .env(
            "DATABASE_URL",
            format!("{url}?application_name=qx09_{role}"),
        )
        .spawn()
        .unwrap()
}

async fn ownership(db: &PgPool, from: &str, to: &str, boss: i64) {
    let mut tx = db.begin().await.unwrap();
    let before: String = sqlx::query_scalar("SELECT authority FROM qx_owner FOR UPDATE")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(before, from);
    let valid: bool = sqlx::query_scalar(
        "SELECT
  NOT EXISTS(SELECT FROM fiscal_sequence_review WHERE reconciled IS NOT TRUE)
  AND NOT EXISTS(SELECT FROM fiscal_jobs WHERE owner_id IS NOT NULL OR lease_until IS NOT NULL)
  AND NOT EXISTS(SELECT FROM fiscal_attempts WHERE finished_at IS NULL)
  AND NOT EXISTS(SELECT FROM qx_balance WHERE disposition='BLOCK')
  AND (SELECT count(*) FROM qx_balance WHERE disposition='CHECK_BOSS')=$1
  AND (SELECT count(*) FROM qx_balance WHERE disposition='MANUAL_REVIEW')=1
  AND NOT EXISTS(SELECT FROM qx_balance GROUP BY id HAVING count(*)<>1)
  AND NOT EXISTS(SELECT FROM fiscal_work WHERE company_id IS NULL OR document_id IS NULL)
  AND NOT EXISTS(SELECT FROM fiscal_work WHERE result IS NULL AND kind='INVOICE' AND $2='nest')",
    )
    .bind(boss)
    .bind(to)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(valid, "cannot reconcile {from} -> {to}");
    sqlx::query("UPDATE qx_owner SET authority=$1")
        .bind(to)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let balances: Vec<(String, i64)> = sqlx::query_as(
        "SELECT disposition,count(*) FROM qx_balance GROUP BY disposition ORDER BY 1",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let next:Vec<(String,String,i64)>=sqlx::query_as("SELECT left(company_id::text,1),document_type::text,next_value FROM fiscal_sequence_review WHERE environment='SANDBOX' AND branch_code='001' ORDER BY 1,2").fetch_all(db).await.unwrap();
    println!("09 {from} -> {to} {balances:?} next {next:?}");
    // Exercise stale Rust workers and writers against PostgreSQL directly.
    let mut probe = db.begin().await.unwrap();
    if to != "rust" {
        sqlx::query("SET LOCAL application_name='qx09_worker'")
            .execute(&mut *probe)
            .await
            .unwrap();
    }
    let err = sqlx::query(
        "UPDATE fiscal_sequences SET next_value=next_value WHERE document_type='INVOICE'",
    )
    .execute(&mut *probe)
    .await
    .unwrap_err();
    assert_eq!(err.as_database_error().unwrap().code().unwrap(), "42501");
    probe.rollback().await.unwrap();
    if to == "nest" && count(db, "SELECT count(*) FROM fiscal_jobs WHERE result IS NULL").await > 0
    {
        let mut late = db.begin().await.unwrap();
        sqlx::query("SET LOCAL application_name='qx09_worker'")
            .execute(&mut *late)
            .await
            .unwrap();
        let err=sqlx::query("UPDATE fiscal_jobs SET owner_id=gen_random_uuid(),lease_version=lease_version+1,
          lease_until=clock_timestamp()+interval '30 seconds' WHERE result IS NULL AND owner_id IS NULL")
          .execute(&mut *late).await.unwrap_err();
        assert_eq!(err.as_database_error().unwrap().code().unwrap(), "42501");
        late.rollback().await.unwrap();
        println!("09 late worker lease denied by PostgreSQL");
    }
}

async fn historical(db: &PgPool) -> Value {
    sqlx::query_scalar("WITH original AS (
        SELECT * FROM fiscal_documents WHERE idempotency_key IN ('historical','public-point','padded-quantity','note')
    ) SELECT jsonb_build_object(
        'documents',(SELECT jsonb_agg(to_jsonb(d) ORDER BY id) FROM original d),
        'orders',(SELECT jsonb_agg(to_jsonb(k) ORDER BY k.id) FROM fiscal_idempotency_keys k
            JOIN original d ON d.id=k.fiscal_document_id),
        'artifacts',(SELECT jsonb_agg(to_jsonb(x) ORDER BY x.id) FROM fiscal_xml_artifacts x
            JOIN original d ON d.id=x.fiscal_document_id),
        'submissions',(SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM fiscal_submissions s
            JOIN original d ON d.id=s.fiscal_document_id),
        'revoked',(SELECT jsonb_agg(to_jsonb(k) ORDER BY id) FROM api_keys k WHERE status='REVOKED')
    )").fetch_one(db).await.unwrap()
}

async fn pause(db: &PgPool, app: &App) {
    control(db, json!({"action":"pause"})).await;
    assert_eq!(http(app, "POST", FE, "{}").await.0, 503);
}

async fn inspect(db: &PgPool) -> BTreeMap<String, (i64, String)> {
    let root = std::path::PathBuf::from(env::var("LOCAL_STORAGE_PATH").unwrap());
    let files:Vec<(String,String,Option<i32>)>=sqlx::query_as("SELECT storage_key,sha256,size_bytes FROM fiscal_artifacts
 UNION ALL SELECT storage_key,sha256,size_bytes FROM receiver_artifacts
 UNION ALL SELECT unsigned_xml_storage_key,unsigned_xml_sha256,NULL FROM receiver_artifacts WHERE unsigned_xml_storage_key IS NOT NULL
 UNION ALL SELECT unsigned_xml_storage_key,unsigned_xml_sha256,NULL FROM fiscal_xml_artifacts WHERE unsigned_xml_storage_key IS NOT NULL")
 .fetch_all(db).await.unwrap();
    for (key, digest, size) in &files {
        assert_eq!(root.join(key).parent().unwrap(), root);
        let bytes = std::fs::read(root.join(key)).unwrap();
        if let Some(n) = size {
            assert_eq!(*n as usize, bytes.len());
        }
        assert_eq!(&format!("{:x}", Sha256::digest(bytes)), digest);
    }
    let mut state = snapshot(db).await;
    for key in ["api_keys", "audit_logs", "qx_owner"] {
        state.remove(key);
    }
    println!(
        "09 {} verified objects, {} tables, fiscal_documents {:?}",
        files.len(),
        state.len(),
        state["fiscal_documents"]
    );
    state
}

async fn create(app: &App, path: &str, key: &str, order: &Value, status: u16) -> Value {
    expect(
        keyed(app, "POST", path, &order.to_string(), key).await,
        status,
    )
}

async fn read_sale(app: &App, doc: &Value) -> Value {
    let id = doc["id"].as_str().unwrap();
    let result = expect(
        http(app, "GET", &format!("/api/v1/fiscal-documents/{id}"), "").await,
        200,
    );
    for field in ["clave", "id", "consecutive", "totals", "companyId"] {
        assert_eq!(result[field], doc[field], "{field}");
    }
    result
}

fn supplier(company: &str, decision: &str, n: u32) -> Value {
    let mut order = message(decision, n);
    if company == B {
        let bytes = STANDARD
            .decode(order["invoiceAcceptanceXmlBase64"].as_str().unwrap())
            .unwrap();
        let xml = String::from_utf8(bytes)
            .unwrap()
            .replace("3101000001", "3101000000")
            .replace("3101000002", "3101000001")
            .replace("3101000000", "3101000002");
        order["invoiceAcceptanceXmlBase64"] = json!(STANDARD.encode(xml));
        order["invoiceXmlBase64"] = json!(env::var(format!("QX_INVOICE_{n}")).unwrap());
    }
    order
}

async fn partition(
    db: &PgPool,
    app: &App,
    wrong: &App,
    company: &str,
    sale: &Value,
    calls: &AtomicUsize,
) -> (Value, Vec<Value>, Vec<Value>) {
    let base = format!("/api/v1/companies/{company}/fiscal-documents/SANDBOX");
    let path = format!("{base}/invoices");
    let mut body = sale.clone();
    if company == B {
        body["receiver"]["identificationNumber"] = json!("3101000001");
    }
    let mut api = service(true, company);
    control(db, json!({"action":"rust"})).await;
    let mut worker = if company == B {
        health::verify(db, &mut api, app, calls).await
    } else {
        service(false, company)
    };
    if company == A {
        until(
            db,
            "legacy_job IS NOT NULL AND result='ACCEPTED' AND post_count=1",
        )
        .await;
        let legacy = env::var("QX_ID").unwrap();
        let old = expect(
            http(
                app,
                "GET",
                &format!("/api/v1/fiscal-documents/{legacy}"),
                "",
            )
            .await,
            200,
        );
        assert_eq!(old["id"], legacy);
        for uri in [
            "/api/v1/auth/login",
            "/api/v1/lab/credit-notes",
            "/api/v2/invoices",
            "/api/v1/companies",
        ] {
            assert_eq!(http(app, "POST", uri, "{}").await.0, 404);
        }
    }
    create(wrong, &path, "cross", &body, 403).await;
    let scope = company.parse::<Uuid>().unwrap();
    let expires:String=sqlx::query_scalar("SELECT valid_to::text FROM fiscal_signing_certificates WHERE company_id=$1 AND environment='SANDBOX' AND status='ACTIVE'").bind(scope).fetch_one(db).await.unwrap();
    let expiry = "UPDATE fiscal_signing_certificates SET valid_to=$2::text::timestamp WHERE company_id=$1 AND environment='SANDBOX' AND status='ACTIVE'";
    sqlx::query(expiry)
        .bind(scope)
        .bind((chrono::Utc::now().naive_utc() - chrono::Duration::seconds(1)).to_string())
        .execute(db)
        .await
        .unwrap();
    let before = inspect(db).await;
    create(app, &path, "expired", &body, 422).await;
    assert_eq!(inspect(db).await, before);
    sqlx::query(expiry)
        .bind(scope)
        .bind(expires)
        .execute(db)
        .await
        .unwrap();
    let doc = create(app, &path, "qx09-sale", &body, 201).await;
    assert_eq!(doc["companyId"], company);
    assert_eq!(doc["sequenceValue"], if company == A { "9" } else { "7" });
    adjustments::submit(db, app, &path, &doc, "ACCEPTED").await;
    let current = read_sale(app, &doc).await;
    assert_eq!(current["status"], "ACCEPTED");
    assert_eq!(
        create(app, &path, "qx09-sale", &body, 201).await["id"],
        doc["id"]
    );
    // Freeze A before taking more work. B completes both notes and all three
    // messages now, while A only resumes after the rollback checkpoint.
    if company == A {
        worker.kill().await.unwrap();
    }
    let mut pending = vec![];
    let mut notes = vec![];
    for (resource, kind) in [("credit-notes", "PARTIAL"), ("debit-notes", "INCREASE")] {
        let route = format!("{base}/{resource}");
        let order = json!({"sourceDocumentId":doc["id"],"adjustment":kind,"referenceCode":"02",
      "referenceReason":"Ajuste expreso","lines":[{"lineNumber":1,"cabysCode":"8313100000100",
      "unitMeasure":"Unid","description":"Ajuste","quantity":"1","unitPrice":"400","taxCode":"01",
      "taxRateCode":"08","taxRate":"13","taxAmount":"52"}]});
        let note = create(app, &route, kind, &order, 201).await;
        assert_eq!(note["sourceFiscalDocumentId"], doc["id"]);
        if company == A {
            let id = note["id"].as_str().unwrap();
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
            let queued = expect(
                http(app, "POST", &format!("{route}/{id}/submit"), "{}").await,
                202,
            );
            notes.push(json!({"path":format!("{route}/{id}"),"doc":note,
                "prepared":prepared,"submission":queued["submissionId"]}));
        } else {
            adjustments::submit(db, app, &route, &note, "ACCEPTED").await;
        }
    }
    for (i, decision) in ["ACCEPT", "PARTIAL", "REJECT"].iter().enumerate() {
        let route = format!("{base}/receiver-messages");
        let order = supplier(
            company,
            decision,
            i as u32 + if company == A { 1 } else { 4 },
        );
        let key = Uuid::new_v4().to_string();
        let mr = create(app, &route, &key, &order, 202).await;
        assert_eq!(mr["decision"], *decision);
        assert_eq!(
            mr["receiverSequence"],
            format!("001000010{}0000000001", i + 5)
        );
        assert_eq!(
            create(app, &route, &key, &order, 200).await["operationId"],
            mr["operationId"]
        );
        pending.push(mr);
    }
    if company == B {
        received(db, app, company, &pending).await;
        worker.kill().await.unwrap();
    }
    pause(db, app).await;
    api.kill().await.unwrap();
    (current, pending, notes)
}

async fn received(db: &PgPool, app: &App, company: &str, messages: &[Value]) {
    for mr in messages {
        let id = mr["operationId"].as_str().unwrap();
        until(
            db,
            &format!("receiver_message_id='{id}' AND result='ACCEPTED' AND post_count=1"),
        )
        .await;
        let route =
            format!("/api/v1/companies/{company}/fiscal-documents/SANDBOX/receiver-messages/{id}");
        let reply = expect(http(app, "GET", &route, "").await, 200);
        for key in ["decision", "receiverSequence", "invoiceKey", "operationId"] {
            assert_eq!(mr[key], reply[key]);
        }
        assert_eq!(reply["haciendaStatus"], "ACCEPTED");
        assert_eq!(reply["deliveryStatus"], "FINISHED");
        assert_eq!(reply["artifacts"].as_array().unwrap().len(), 2);
        for kind in ["SIGNED_XML", "HACIENDA_RESPONSE_XML"] {
            let data = expect(
                http(app, "GET", &format!("{route}/artifacts/{kind}"), "").await,
                200,
            );
            let bytes = data.as_str().unwrap();
            let (hash, size): (String, i32) = sqlx::query_as(
                "SELECT sha256,size_bytes FROM receiver_artifacts
                WHERE message_id=$1 AND kind=$2",
            )
            .bind(id.parse::<Uuid>().unwrap())
            .bind(kind)
            .fetch_one(db)
            .await
            .unwrap();
            assert_eq!(bytes.len(), size as usize);
            assert_eq!(format!("{:x}", Sha256::digest(bytes)), hash);
            assert!(bytes.contains(mr["invoiceKey"].as_str().unwrap()));
            assert!(bytes.contains(mr["receiverSequence"].as_str().unwrap()));
        }
    }
}

async fn downloads(app: &App, doc: &Value) {
    let id = doc["id"].as_str().unwrap();
    let path = format!("{FE}/{id}");
    let state = expect(
        http(app, "GET", &format!("{path}/submission"), "").await,
        200,
    );
    assert_eq!(state["status"], "ACCEPTED");
    assert_eq!(state["attemptCount"], 1);
    let artifacts = expect(
        http(app, "GET", &format!("{path}/artifacts"), "").await,
        200,
    );
    let items = artifacts.as_array().unwrap();
    assert_eq!(items.len(), 2);
    for item in items {
        let artifact = item["id"].as_str().unwrap();
        let data = expect(
            http(
                app,
                "GET",
                &format!("{path}/artifacts/{artifact}/download"),
                "",
            )
            .await,
            200,
        );
        let xml = data.as_str().unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(xml)), item["sha256"]);
        assert!(xml.contains(doc["clave"].as_str().unwrap()));
    }
}

pub(super) async fn run(db: &PgPool, app: &App, other: &App, sale: &Value, calls: &AtomicUsize) {
    let start = std::time::Instant::now();
    unbacked_series(db, other, sale).await;
    activate(
        db,
        TENANT.parse().unwrap(),
        Target {
            company: B.parse().unwrap(),
            environment: Environment::Sandbox,
        },
        &env::var("QX_OTHER").unwrap(),
    )
    .await
    .unwrap();
    let history = inspect(db).await;
    let original = historical(db).await;
    assert_eq!(original["documents"].as_array().unwrap().len(), 4);
    // A pre-existing, signed invoice, not yet submitted. The reference
    // receives the express submit request and owns its pg-boss publication.
    let prepared = prepare(db, app, sale, "qx09-existing").await;
    exec(db, include_str!("../../lab/transition.sql")).await;
    pause(db, app).await;
    ownership(db, "pause", "nest", 0).await;
    control(db, json!({"action":"nest"})).await;
    let historical_id = env::var("QX_ID").unwrap();
    let previous = expect(
        http(
            app,
            "GET",
            &format!("/api/v1/fiscal-documents/{historical_id}"),
            "",
        )
        .await,
        200,
    );
    let submission = http(app, "POST", &format!("{FE}/{prepared}/submit"), "{}").await;
    let pending = if matches!(submission.0, 502 | 504) {
        // A slow first pg-boss publication may outlive the client.
        // Recover by read only. The adoption transaction still requires
        // exactly one matching, persisted job before changing authority.
        println!("09 recovering HTTP {} by submission identity", submission.0);
        sleep(Duration::from_secs(4)).await;
        expect(
            http(app, "GET", &format!("{FE}/{prepared}/submission"), "").await,
            200,
        )
    } else {
        expect(submission, 202)
    };
    assert_eq!(pending["status"], "QUEUED");
    pause(db, app).await;
    ownership(db, "nest", "pause", 1).await;
    let before = inspect(db).await;
    control(db,json!({"action":"retire","sid":pending["submissionId"],"actor":app.id.to_string(),"policy":policy().unwrap()})).await;
    let mut after = inspect(db).await;
    assert_eq!(after["fiscal_jobs"].0, 1);
    after.insert("fiscal_jobs".into(), before["fiscal_jobs"].clone());
    assert_eq!(before, after);
    ownership(db, "pause", "rust", 0).await;
    let (current, messages, notes) = partition(db, app, other, A, sale, calls).await;
    let _ = partition(db, other, app, B, sale, calls).await;
    ownership(db, "rust", "pause", 0).await;
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_work WHERE result IS NULL AND kind<>'INVOICE' AND post_count=0").await,5);
    let frozen = inspect(db).await;
    let tickets = batch::frozen(db).await;
    assert!(
        historical(db).await == original,
        "altered historical data before rollback"
    );
    assert_eq!(frozen["qx_calls"].0, 32);
    assert_eq!(
        frozen["fiscal_documents"].0 - history["fiscal_documents"].0,
        7
    );
    ownership(db, "pause", "nest", 0).await;
    control(db, json!({"action":"nest"})).await;
    assert_eq!(read_sale(app, &previous).await, previous);
    assert_eq!(read_sale(app, &current).await, current);
    downloads(app, &current).await;
    let sale_id = current["id"].as_str().unwrap();
    let submitted = expect(
        http(app, "POST", &format!("{FE}/{sale_id}/submit"), "{}").await,
        202,
    );
    assert_eq!(submitted["status"], "ACCEPTED");
    assert_eq!(submitted["attemptCount"], 1);
    for name in ["receiver-messages", "credit-notes", "debit-notes"] {
        let route = FE.replace("invoices", name);
        assert_eq!(http(app, "POST", &route, "{}").await.0, 503);
    }
    let replay = create(app, FE, "qx09-sale", sale, 201).await;
    assert_eq!(replay["id"], current["id"]);
    assert_eq!(inspect(db).await, frozen);
    let next = create(app, FE, "qx09-next", sale, 201).await;
    assert_eq!(next["consecutive"], "00100001010000000010");
    assert_ne!(next["clave"], current["clave"]);
    assert_eq!(
        create(app, FE, "qx09-next", sale, 201).await["id"],
        next["id"]
    );
    let updated = inspect(db).await;
    for (name, rows) in frozen {
        if !matches!(
            name.as_str(),
            "fiscal_documents" | "fiscal_sequences" | "fiscal_idempotency_keys"
        ) {
            assert_eq!(&updated[&name], &rows, "{name}");
        }
    }
    println!(
        "09 rollback at {:?}, Nest recovered sale #9, both XML, replay, #10; 5 frozen jobs unchanged",
        start.elapsed()
    );
    pause(db, app).await;
    ownership(db, "nest", "pause", 0).await;
    control(db, json!({"action":"retire"})).await;
    assert_eq!(batch::frozen(db).await, tickets);
    let delayed = batch::slow(db).await;
    if delayed {
        batch::negative(db, &tickets).await;
    }
    ownership(db, "pause", "rust", 0).await;
    let mut api = service(true, A);
    control(db, json!({"action":"rust"})).await;
    let opened = std::time::Instant::now();
    let mut worker = service(false, A);
    assert_eq!(read_sale(app, &next).await["id"], next["id"]);
    batch::resume(db, &tickets, opened, &messages[0], delayed).await;
    received(db, app, A, &messages).await;
    assert_eq!(notes.len(), 2);
    for note in notes {
        let path = note["path"].as_str().unwrap();
        let status = expect(
            http(app, "GET", &format!("{path}/submission"), "").await,
            200,
        );
        assert_eq!(status["submissionId"], note["submission"]);
        assert_eq!(status["status"], "ACCEPTED");
        assert_eq!(status["attemptCount"], 1);
        assert_eq!(note["doc"]["sourceFiscalDocumentId"], current["id"]);
        adjustments::artifacts(
            app,
            path,
            &note["doc"],
            &note["prepared"],
            &status,
            "ACCEPTED",
        )
        .await;
    }
    until(
        db,
        "(SELECT count(*) FROM fiscal_jobs WHERE result='ACCEPTED')=13",
    )
    .await;
    worker.kill().await.unwrap();
    pause(db, app).await;
    api.kill().await.unwrap();
    ownership(db, "rust", "pause", 0).await;
    let final_state = inspect(db).await;
    assert_eq!(
        count(
            db,
            "SELECT
        (SELECT count(*) FROM fiscal_artifacts) + (SELECT count(*) FROM receiver_artifacts)
        + (SELECT count(unsigned_xml_storage_key) FROM fiscal_xml_artifacts)
        + (SELECT count(unsigned_xml_storage_key) FROM receiver_artifacts)"
        )
        .await,
        40
    );
    assert_eq!(final_state["fiscal_documents"].0, 12);
    assert_eq!(final_state["receiver_messages"].0, 6);
    assert_eq!(
        count(db, "SELECT count(*) FROM fiscal_work WHERE result IS NULL").await,
        0
    );
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_submissions s JOIN fiscal_documents d ON d.id=s.fiscal_document_id WHERE d.idempotency_key='qx09-next'").await,0);
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_sequence_review WHERE reconciled
        AND environment='SANDBOX' AND branch_code='001' AND terminal_code='00001' AND next_value=CASE
        WHEN document_type='INVOICE' THEN CASE WHEN left(company_id::text,1)='a' THEN 11 ELSE 8 END
        WHEN document_type='CREDIT_NOTE' AND left(company_id::text,1)='a' THEN 3 ELSE 2 END").await,12);
    assert!(
        historical(db).await == original,
        "altered historical data after restart"
    );
    assert_eq!(
        final_state["fiscal_documents"].0 - history["fiscal_documents"].0,
        8
    );
    assert_eq!(final_state["receiver_messages"].0, 6);
    assert_eq!(final_state["receiver_artifacts"].0, 12);
    assert_eq!(final_state["fiscal_jobs"].0, 13);
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_jobs j WHERE post_count=1 AND (SELECT count(*) FROM qx_calls WHERE job=j.id AND phase='POST')=1 AND result='ACCEPTED'").await,13);
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM (SELECT company_id,kind FROM fiscal_work GROUP BY 1,2) t"
        )
        .await,
        12
    );
    assert_eq!(
        count(db, "SELECT count(*) FROM api_keys WHERE status='REVOKED'").await,
        1
    );
    println!(
        "09 {:?}: 2 issuers, 2 apps, 13 requested deliveries, 13 POSTs, 13 accepted, 1 manual hold",
        start.elapsed()
    );
}
