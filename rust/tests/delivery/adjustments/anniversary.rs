use super::*;

const EXPIRED: &str = "CORRECTION_REFERENCE_EXPIRED";

fn child_at(api: bool, instant: &str) -> Child {
    command(api, true)
        .env("QX_TEST_FISCAL_INSTANT", instant)
        .spawn()
        .unwrap()
}
async fn restart(api: &mut Child, instant: &str) {
    api.kill().await.unwrap();
    *api = child_at(true, instant);
    for _ in 0..100 {
        if TcpStream::connect("127.0.0.1:3000").await.is_ok() {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("fiscal API did not start");
}

struct Window {
    label: &'static str,
    issued: &'static str,
    last: &'static str,
    expired: &'static str,
    review: bool,
}

struct Note {
    kind: &'static str,
    path: String,
    key: String,
    order: Value,
    doc: Value,
    prepared: Option<Value>,
}

fn id(doc: &Value) -> &str {
    doc["id"].as_str().unwrap()
}

async fn prepare(client: &App, doc: &Value, code: u16) -> Value {
    expect(
        http(
            client,
            "POST",
            &format!("/api/v1/fiscal-documents/{}/prepare-xml", id(doc)),
            "{}",
        )
        .await,
        code,
    )
}

async fn fingerprint(db: &PgPool, doc: &Value) -> String {
    sqlx::query_scalar("SELECT x.signed_xml_sha256 FROM fiscal_xml_artifacts x
        JOIN fiscal_submissions s ON s.fiscal_document_id=x.fiscal_document_id
            AND s.signed_xml_storage_key=x.signed_xml_storage_key AND s.signed_xml_sha256=x.signed_xml_sha256
        WHERE x.fiscal_document_id=$1 AND x.signature_verified_at IS NOT NULL AND x.xsd_validation_status='VALID'")
        .bind(id(doc).parse::<Uuid>().unwrap()).fetch_one(db).await.unwrap()
}

impl Note {
    async fn issue(
        db: &PgPool,
        client: &App,
        base: &str,
        invoice: &Value,
        window: &Window,
        kind: &'static str,
    ) -> Self {
        let (resource, mode) = if kind == "nc" {
            ("credit-notes", "PARTIAL")
        } else {
            ("debit-notes", "INCREASE")
        };
        let path = format!("{base}/{resource}");
        let key = format!("rd-{}-{kind}", window.label);
        let order = json!({"sourceDocumentId":invoice["id"],"adjustment":mode,"referenceCode":"02",
            "referenceReason":"Aniversario","lines":[{"lineNumber":1,"cabysCode":"8313100000100",
            "unitMeasure":"Unid","description":"Ajuste","quantity":"1","unitPrice":"100","taxCode":"01",
            "taxRateCode":"08","taxRate":"13","taxAmount":"13"}]});
        let doc = create(client, &path, &key, &order, 201).await;
        assert_eq!(doc["issueDate"], window.last);
        assert_eq!(doc["referenceSnapshot"]["issueDate"], window.issued);
        assert_eq!(doc["referenceSnapshot"]["clave"], invoice["clave"]);
        let prepared = if window.review {
            let proof = prepare(client, &doc, 201).await;
            expect(
                http(client, "POST", &format!("{path}/{}/submit", id(&doc)), "{}").await,
                202,
            );
            until(db,&format!("document_id='{}' AND result='REVIEW' AND uncertain AND post_count=1 AND query_count=3",id(&doc))).await;
            Some(proof)
        } else {
            submit(db, client, &path, &doc, "ACCEPTED").await;
            None
        };
        println!(
            "VD {key} {} issued {} referenced {} {} signed {}",
            id(&doc),
            window.last,
            window.issued,
            invoice["clave"],
            fingerprint(db, &doc).await
        );
        Self {
            kind,
            path,
            key,
            order,
            doc,
            prepared,
        }
    }

    async fn expired(&self, db: &PgPool, client: &App, window: &Window) {
        let before = fiscal_snapshot(db).await;
        let rejected = create(
            client,
            &self.path,
            &format!("{}-late", self.key),
            &self.order,
            409,
        )
        .await;
        assert_eq!(rejected["error"]["code"], EXPIRED);
        let previous = create(client, &self.path, &self.key, &self.order, 201).await;
        assert_eq!(id(&previous), id(&self.doc));
        assert_eq!(previous["clave"], self.doc["clave"]);
        assert_eq!(before, fiscal_snapshot(db).await);
        println!(
            "VD {} {} new 409 {EXPIRED}, replay 201 same identity, no fiscal effects",
            self.key, window.expired
        );
    }

    async fn after_send(&self, db: &PgPool, client: &App) {
        let doc = id(&self.doc);
        let path = format!("{}/{doc}", self.path);
        let hash = fingerprint(db, &self.doc).await;
        if self.prepared.is_some() {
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
                &format!(
                    "document_id='{doc}' AND result='ACCEPTED' AND post_count=1 AND query_count=4"
                ),
            )
            .await;
        }
        let status = expect(
            http(client, "GET", &format!("{path}/submission"), "").await,
            200,
        );
        assert_eq!(status["status"], "ACCEPTED");
        assert_eq!(status["attemptCount"], 1);
        assert_eq!(hash, fingerprint(db, &self.doc).await);
        let proof = json!({"signedXmlSha256":hash});
        artifacts(
            client,
            &path,
            &self.doc,
            self.prepared.as_ref().unwrap_or(&proof),
            &status,
            "ACCEPTED",
        )
        .await;
        let posts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM qx_calls WHERE phase='POST' AND scenario=$1")
                .bind(&self.key)
                .fetch_one(db)
                .await
                .unwrap();
        assert_eq!(posts, 1);
        println!(
            "VD {} expired read ACCEPTED, signed digest unchanged, POST=1 queries={}",
            self.key, status["reconciliationAttemptCount"]
        );
    }
}

struct Pending {
    unsigned: Value,
    signed: String,
    queued: String,
}

impl Pending {
    // Each state starts from a separately authorized and still valid order.
    async fn stage(client: &App, note: &Note) -> Self {
        let create_one = |label: &str| {
            let key = format!("rd-pending-{}-{label}", note.kind);
            async move { create(client, &note.path, &key, &note.order, 201).await }
        };
        let unsigned = create_one("sign").await;
        let doc = create_one("submit").await;
        prepare(client, &doc, 201).await;
        let signed = format!("{}/{}/submit", note.path, id(&doc));
        let doc = create_one("work").await;
        prepare(client, &doc, 201).await;
        let queued = id(&doc).to_owned();
        expect(
            http(
                client,
                "POST",
                &format!("{}/{queued}/submit", note.path),
                "{}",
            )
            .await,
            202,
        );
        Self {
            unsigned,
            signed,
            queued,
        }
    }

    async fn blocked(&self, db: &PgPool, client: &App) {
        let before = fiscal_snapshot(db).await;
        assert_eq!(
            prepare(client, &self.unsigned, 409).await["error"]["code"],
            EXPIRED
        );
        assert_eq!(
            expect(http(client, "POST", &self.signed, "{}").await, 409)["error"]["code"],
            EXPIRED
        );
        assert_eq!(before, fiscal_snapshot(db).await);
        println!(
            "VD {} expired before sign and admission, 409 {EXPIRED}, no new artifact or submission",
            self.unsigned["type"]
        );
    }
}

pub(in crate::delivery) async fn verify(
    db: &PgPool,
    base: &str,
    client: &App,
    sale: &Value,
    api: &mut Child,
) {
    let fe = format!("{base}/invoices");
    for window in [
        // 28 February 23:59:59 in Costa Rica, although the UTC day is 29.
        Window {
            label: "ordinary",
            issued: "2016-02-29T05:59:59.123Z",
            last: "2026-03-01T05:59:59.123Z",
            expired: "2026-03-01T05:59:59.124Z",
            review: false,
        },
        // 29 February 13:15:00 in Costa Rica, clamped to the 28th.
        Window {
            label: "review",
            issued: "2016-02-29T19:15:00.456Z",
            last: "2026-02-28T19:15:00.456Z",
            expired: "2026-02-28T19:15:00.457Z",
            review: true,
        },
    ] {
        restart(api, window.issued).await;
        let mut worker = child_at(false, window.issued);
        let invoice = create(client, &fe, &format!("rd-fe-{}", window.label), sale, 201).await;
        assert_eq!(invoice["issueDate"], window.issued);
        submit(db, client, &fe, &invoice, "ACCEPTED").await;
        let digest = fingerprint(db, &invoice).await;
        worker.kill().await.unwrap();
        println!(
            "VD {} accepted invoice {} {} signed {digest}",
            window.label,
            id(&invoice),
            window.issued
        );

        restart(api, window.last).await;
        let mut worker = child_at(false, window.last);
        let mut notes = Vec::new();
        for kind in ["nc", "nd"] {
            notes.push(Note::issue(db, client, base, &invoice, &window, kind).await);
        }
        worker.kill().await.unwrap();
        let mut pending = Vec::new();
        if window.review {
            for note in &notes {
                pending.push(Pending::stage(client, note).await);
            }
        }
        restart(api, window.expired).await;
        assert_eq!(count(db,&format!("SELECT count(*) FROM fiscal_signing_certificates WHERE company_id='{A}'
            AND status='ACTIVE' AND environment='SANDBOX' AND valid_from<=timezone('UTC',clock_timestamp())
            AND valid_to>timezone('UTC',clock_timestamp())")).await,1);
        for note in &notes {
            note.expired(db, client, &window).await;
        }
        for item in &pending {
            item.blocked(db, client).await;
        }
        let mut worker = child_at(false, window.expired);
        for item in &pending {
            until(db,&format!("document_id='{}' AND result='REVIEW' AND last_code='ERROR_LOCAL_CHECK' AND post_count=0",item.queued)).await;
            println!(
                "VD {} queued before expiry, worker REVIEW ERROR_LOCAL_CHECK, no calls",
                item.queued
            );
        }
        assert_eq!(
            count(
                db,
                "SELECT count(*) FROM qx_calls WHERE scenario LIKE 'rd-pending-%'"
            )
            .await,
            0
        );
        for note in &notes {
            note.after_send(db, client).await;
        }
        worker.kill().await.unwrap();
        assert_eq!(digest, fingerprint(db, &invoice).await);
    }
}
