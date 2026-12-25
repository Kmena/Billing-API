use super::*;

fn route(id: Uuid) -> String {
    format!("/api/v1/fiscal-documents/{id}/prepare-xml")
}

pub(super) async fn contract(db: &PgPool, id: Uuid, reply: &Value, status: &str, attempts: i32) {
    use sqlx::Row;
    let rows=sqlx::query("SELECT x.id,x.schema_version,x.unsigned_xml_sha256,x.signed_xml_sha256,x.signing_certificate_id,
        (extract(epoch FROM x.signed_at)*1000)::bigint AS signed,
        (extract(epoch FROM x.signature_verified_at)*1000)::bigint AS verified
        FROM fiscal_xml_artifacts x JOIN fiscal_documents d ON d.id=x.fiscal_document_id
        AND d.tenant_id=x.tenant_id AND d.company_id=x.company_id AND d.environment=x.environment AND d.type=x.document_type
        WHERE d.id=$1 AND d.status::text=$2 AND x.xml_profile_version='serializer-v1'
        AND x.processing_attempt_count=$3 AND x.xsd_validation_status='VALID'")
        .bind(id).bind(status).bind(attempts).fetch_all(db).await.unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(reply.as_object().unwrap().len(), 9);
    assert_eq!(reply["fiscalDocumentId"], id.to_string());
    assert_eq!(reply["artifactId"], row.get::<Uuid, _>("id").to_string());
    assert_eq!(
        reply["certificateId"],
        row.get::<Uuid, _>("signing_certificate_id").to_string()
    );
    assert_eq!(reply["status"], status);
    assert_eq!(reply["schemaVersion"], "v4.4");
    assert_eq!(
        reply["schemaVersion"],
        row.get::<String, _>("schema_version")
    );
    for (key, column) in [
        ("signedXmlSha256", "signed_xml_sha256"),
        ("unsignedXmlSha256", "unsigned_xml_sha256"),
    ] {
        assert_eq!(reply[key], row.get::<String, _>(column));
        assert_eq!(reply[key].as_str().unwrap().len(), 64);
    }
    for (key, column) in [("signedAt", "signed"), ("signatureVerifiedAt", "verified")] {
        let stamp = reply[key].as_str().unwrap();
        assert_eq!(stamp.len(), 24);
        assert!(stamp.ends_with('Z'));
        assert_eq!(
            chrono::DateTime::parse_from_rfc3339(stamp)
                .unwrap()
                .timestamp_millis(),
            row.get::<i64, _>(column)
        );
    }
}

pub(super) async fn initial(
    db: &PgPool,
    writer: &App,
    reader: &App,
    wrong: &App,
    id: Uuid,
    kind: Kind,
) -> Value {
    let path = route(id);
    let empty = json!({});
    let files = inventory();
    let before = fiscal_snapshot(db).await;
    expect(request(db, reader, &path, "", &empty).await, 403);
    expect(request(db, wrong, &path, "", &empty).await, 404);
    assert_eq!(files, inventory());
    assert_eq!(before, fiscal_snapshot(db).await);
    let (one, two) = tokio::join!(
        request(db, writer, &path, "", &empty),
        request(db, writer, &path, "", &empty)
    );
    let reply = expect(one, 201);
    assert_eq!(reply, expect(two, 201));
    let status = if kind == Kind::Invoice {
        "READY_TO_SUBMIT"
    } else {
        "XML_VALIDATED"
    };
    contract(db, id, &reply, status, 1).await;
    let after = fiscal_snapshot(db).await;
    for key in [
        "fiscal_submissions",
        "fiscal_jobs",
        "fiscal_attempts",
        "delivery_attempts",
        "document_deliveries",
        "fiscal_sequences",
    ] {
        assert_eq!(before[key], after[key]);
    }
    assert_eq!(files.len() + 2, inventory().len());
    let prepared = inventory();
    assert_eq!(
        reply,
        expect(request(db, writer, &path, "", &empty).await, 201)
    );
    assert_eq!(prepared, inventory());
    assert_eq!(after, fiscal_snapshot(db).await);
    println!(
        "VC {kind:?} {id} POST 201 twice + repeat, {status}, artifact {} certificate {} signed {} verified {}, unsigned {}, signed {}",
        reply["artifactId"],
        reply["certificateId"],
        reply["signedAt"],
        reply["signatureVerifiedAt"],
        reply["unsignedXmlSha256"],
        reply["signedXmlSha256"]
    );
    reply
}

// In a separate process the simulation can switch the credit gate without
// mutating the environment of the multithreaded integration test.
pub(super) fn isolated(id: Uuid, runtime: &str) {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "emission", "--nocapture"])
        .env_clear();
    for key in ["QX_TEST_DB", "QX_TEST_TOKEN", "LOCAL_STORAGE_PATH"] {
        child.env(key, std::env::var_os(key).unwrap());
    }
    let output = child
        .env("QX_VC_NOTE", id.to_string())
        .env("NODE_ENV", runtime)
        .env("CORRECTIVE_NOTES_STAG_ENABLED", "true")
        .env("USE_REAL_HACIENDA", "false")
        .env("EMAIL_USE_REAL", "false")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success() && stdout.contains("VC isolated note"),
        "VC isolated check failed: {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .find(|l| l.contains("panicked at tests/"))
            .unwrap_or("child failed")
    );
    println!(
        "{}",
        stdout
            .lines()
            .find(|line| line.starts_with("VC isolated note"))
            .unwrap()
    );
}

pub(crate) async fn probe(db: &PgPool, id: Uuid) {
    let writer = app(
        db,
        TENANT,
        A.parse().unwrap(),
        "TEST",
        &["credit-notes:write", "debit-notes:write"],
    )
    .await;
    let path = route(id);
    let files = inventory();
    let before = fiscal_snapshot(db).await;
    if std::env::var("NODE_ENV").unwrap() == "test" {
        // A divergent note cannot be promoted even with an existing signature.
        let totals: Value = sqlx::query_scalar("SELECT totals FROM fiscal_documents WHERE id=$1")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap();
        sqlx::query("UPDATE fiscal_documents SET totals='{}'::jsonb WHERE id=$1")
            .bind(id)
            .execute(db)
            .await
            .unwrap();
        let damaged = fiscal_snapshot(db).await;
        let blocked = expect(request(db, &writer, &path, "", &json!({})).await, 403);
        assert_eq!(blocked["error"]["code"], "FISCAL_ISSUANCE_BLOCKED");
        assert_eq!(damaged, fiscal_snapshot(db).await);
        sqlx::query("UPDATE fiscal_documents SET totals=$1 WHERE id=$2")
            .bind(totals)
            .bind(id)
            .execute(db)
            .await
            .unwrap();
        let reply = expect(request(db, &writer, &path, "", &json!({})).await, 201);
        contract(db, id, &reply, "READY_TO_SUBMIT", 1).await;
        let promoted = fiscal_snapshot(db).await;
        assert_eq!(
            reply,
            expect(request(db, &writer, &path, "", &json!({})).await, 201)
        );
        assert_eq!(promoted, fiscal_snapshot(db).await);
        for (table, value) in &before {
            if table != "fiscal_documents" {
                assert_eq!(value, &promoted[table]);
            }
        }
        println!(
            "VC isolated note {id} changed totals 403, eligible full credit promoted 201 and replay 201, one attempt"
        );
    } else {
        let blocked = expect(request(db, &writer, &path, "", &json!({})).await, 403);
        assert_eq!(blocked["error"]["code"], "FISCAL_ISSUANCE_BLOCKED");
        assert_eq!(before, fiscal_snapshot(db).await);
        println!("VC isolated note {id} denied 403 outside test runtime with simulated providers");
    }
    assert_eq!(files, inventory());
}
