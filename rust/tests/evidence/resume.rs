use super::*;
use std::{env, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env::var_os("LOCAL_STORAGE_PATH").unwrap())
}

struct Attempt {
    id: Uuid,
    artifact: Uuid,
    path: String,
    original: String,
    prior: Option<String>,
}

async fn seed(db: &PgPool, writer: &App, target: Target, state: &str) -> Attempt {
    let sale: Value = serde_json::from_str(&fixture("BODY")).unwrap();
    let order = expect(
        request(db, writer, "invoices", &Uuid::new_v4().to_string(), &sale).await,
        201,
    );
    let id = order["id"].as_str().unwrap().parse().unwrap();
    let artifact = Uuid::new_v4();
    let path = format!("/api/v1/fiscal-documents/{id}/prepare-xml");
    let original = prepare(db, &writer.headers, target, Kind::Invoice, id)
        .await
        .unwrap()
        .as_str()
        .to_owned();
    let prior = (state != "READY_FOR_XML").then(|| format!("prior-{id}.xml"));
    if let Some(name) = &prior {
        std::fs::write(root().join(name), &original).unwrap();
    }
    let digest = prior
        .as_ref()
        .map(|_| format!("{:x}", Sha256::digest(&original)));
    sqlx::query("INSERT INTO fiscal_xml_artifacts(id,tenant_id,company_id,fiscal_document_id,environment,document_type,
        schema_version,xml_profile_version,unsigned_xml_storage_key,unsigned_xml_sha256,processing_attempt_count,last_error_code,
        last_error_message,xsd_validation_status,xsd_validation_errors,updated_at)
        SELECT $1,tenant_id,company_id,id,environment,type,'v4.4','serializer-v1',$3,$4,3,'SIGNER_UNAVAILABLE',
        'Synthetic interruption','INVALID','[{}]'::jsonb,now() FROM fiscal_documents WHERE id=$2")
        .bind(artifact).bind(id).bind(&prior).bind(digest).execute(db).await.unwrap();
    sqlx::query(
        r#"UPDATE fiscal_documents SET status=$1::text::"FiscalDocumentStatus" WHERE id=$2"#,
    )
    .bind(state)
    .bind(id)
    .execute(db)
    .await
    .unwrap();
    Attempt {
        id,
        artifact,
        path,
        original,
        prior,
    }
}

async fn unchanged(
    db: &PgPool,
    before: BTreeMap<String, (i64, String)>,
    files: BTreeMap<std::ffi::OsString, (usize, String)>,
    signed: i64,
) {
    let mut after = snapshot(db).await;
    let mut before = before;
    after.remove("audit_logs");
    before.remove("audit_logs");
    assert_eq!(before, after);
    assert_eq!(inventory(), files);
    assert_eq!(successes(db).await, signed);
}

async fn successes(db: &PgPool) -> i64 {
    count(
        db,
        "SELECT count(*) FROM audit_logs WHERE action='fiscal-xml.signed'",
    )
    .await
}

async fn denied(db: &PgPool, writer: &App, path: &str, status: u16) {
    let rows = snapshot(db).await;
    let files = inventory();
    let signed = successes(db).await;
    expect(request(db, writer, path, "", &json!({})).await, status);
    unchanged(db, rows, files, signed).await;
}

async fn blocked(db: &PgPool, writer: &App, wrong: &App, target: Target) {
    let attempt = seed(db, writer, target, "XML_GENERATED").await;
    denied(db, wrong, &attempt.path, 404).await;
    let name = root().join(attempt.prior.unwrap());
    let original = std::fs::read(&name).unwrap();
    let mut other = original.clone();
    other[2] ^= 1;
    std::fs::write(&name, &other).unwrap();
    denied(db, writer, &attempt.path, 409).await;
    std::fs::write(&name, original).unwrap();
    sqlx::query("UPDATE fiscal_xml_artifacts SET unsigned_xml_sha256=repeat('b',64) WHERE id=$1")
        .bind(attempt.artifact)
        .execute(db)
        .await
        .unwrap();
    denied(db, writer, &attempt.path, 409).await;
    for status in ["ACCEPTED", "REJECTED", "SUPERSEDED"] {
        sqlx::query(
            r#"UPDATE fiscal_documents SET status=$2::text::"FiscalDocumentStatus" WHERE id=$1"#,
        )
        .bind(attempt.id)
        .bind(status)
        .execute(db)
        .await
        .unwrap();
        denied(db, writer, &attempt.path, 404).await;
    }
    sqlx::query("UPDATE fiscal_documents SET status='READY_FOR_XML',disposed_at=now() WHERE id=$1")
        .bind(attempt.id)
        .execute(db)
        .await
        .unwrap();
    denied(db, writer, &attempt.path, 404).await;
    println!(
        "VB denied foreign company, discordant file, conflicting hash, three terminal states and disposed FE without fiscal changes"
    );
}

async fn immutable(db: &PgPool, id: Uuid) -> Value {
    sqlx::query_scalar(
        "SELECT to_jsonb(d)-'status'-'updated_at' FROM fiscal_documents d WHERE id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap()
}

pub(super) async fn check(
    db: &PgPool,
    writer: &App,
    wrong: &App,
    target: Target,
    certificate: Uuid,
) {
    blocked(db, writer, wrong, target).await;
    let independent = connect(2).await;
    for state in ["READY_FOR_XML", "XML_GENERATED", "XML_VALIDATED", "SIGNED"] {
        let Attempt {
            id,
            artifact,
            path,
            original,
            prior,
        } = seed(db, writer, target, state).await;
        let identity = immutable(db, id).await;
        let files = inventory();
        let signed = successes(db).await;
        if state == "READY_FOR_XML" {
            exec(
                db,
                "ALTER TABLE fiscal_artifacts ADD CONSTRAINT vb_failure CHECK(false) NOT VALID",
            )
            .await;
            denied(db, writer, &path, 503).await;
            exec(
                db,
                "ALTER TABLE fiscal_artifacts DROP CONSTRAINT vb_failure",
            )
            .await;
            println!("VB SQL rollback FE {id}: HTTP 503, no new files, original attempt unchanged");
        }
        if state == "SIGNED" {
            // PostgreSQL rejects this deferred constraint only at COMMIT.
            exec(db,"CREATE FUNCTION vb_reject() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'synthetic rollback'; END $$;
                CREATE CONSTRAINT TRIGGER vb_late AFTER INSERT ON fiscal_artifacts DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION vb_reject()").await;
            denied(db, writer, &path, 503).await;
            exec(
                db,
                "DROP TRIGGER vb_late ON fiscal_artifacts; DROP FUNCTION vb_reject()",
            )
            .await;
            println!(
                "VB deferred SQL rollback FE {id}: HTTP 503, no new files, original preserved"
            );
        }
        let empty = json!({});
        let (a, b) = tokio::join!(
            request(db, writer, &path, "", &empty),
            request(&independent, writer, &path, "", &empty)
        );
        let reply = expect(a, 201);
        assert_eq!(reply, expect(b, 201));
        assert_eq!(
            reply,
            expect(request(&independent, writer, &path, "", &empty).await, 201)
        );
        preparation::contract(db, id, &reply, "READY_TO_SUBMIT", 4).await;
        assert_eq!(reply["status"], "READY_TO_SUBMIT");
        assert_eq!(reply["artifactId"], artifact.to_string());
        assert_eq!(reply["fiscalDocumentId"], id.to_string());
        assert_eq!(reply["certificateId"], certificate.to_string());
        assert_eq!(
            reply["unsignedXmlSha256"],
            format!("{:x}", Sha256::digest(&original))
        );
        assert_eq!(immutable(db, id).await, identity);
        assert_eq!(successes(db).await, signed + 1);
        let rows:Vec<(String,String,String,Uuid,i32)>=sqlx::query_as("SELECT x.unsigned_xml_storage_key,x.signed_xml_storage_key,
            x.signed_xml_sha256,a.id,a.size_bytes FROM fiscal_xml_artifacts x JOIN fiscal_artifacts a
            ON a.fiscal_document_id=x.fiscal_document_id AND a.tenant_id=x.tenant_id AND a.company_id=x.company_id
            AND a.type='SIGNED_XML' AND a.superseded_at IS NULL AND a.storage_key=x.signed_xml_storage_key AND a.sha256=x.signed_xml_sha256
            JOIN fiscal_documents d ON d.id=x.fiscal_document_id AND d.status='READY_TO_SUBMIT' AND d.environment=x.environment
            AND d.type=x.document_type AND d.tenant_id=x.tenant_id AND d.company_id=x.company_id
            WHERE d.id=$1 AND x.id=$2 AND x.signing_certificate_id=$3 AND x.schema_version='v4.4' AND x.xml_profile_version='serializer-v1'
            AND x.processing_attempt_count=4 AND x.last_error_code IS NULL AND x.last_error_message IS NULL
            AND x.xsd_validation_errors='[]'::jsonb AND x.xsd_validation_status='VALID' AND x.signed_at IS NOT NULL
            AND x.signature_verified_at IS NOT NULL AND x.xsd_validated_at IS NOT NULL AND x.updated_at>=x.created_at
            AND x.unsigned_xml_sha256=$4 AND x.signature_profile='XAdES-EPES'")
            .bind(id).bind(artifact).bind(certificate).bind(reply["unsignedXmlSha256"].as_str().unwrap())
            .fetch_all(db).await.unwrap();
        assert_eq!(rows.len(), 1);
        let (unsigned, key, digest, entry, size) = &rows[0];
        if let Some(prior) = &prior {
            assert_eq!(unsigned, prior);
        }
        assert!(std::fs::read(root().join(unsigned)).unwrap() == original.as_bytes());
        let bytes = std::fs::read(root().join(key)).unwrap();
        assert_eq!(bytes.len(), *size as usize);
        assert_eq!(*digest, format!("{:x}", Sha256::digest(&bytes)));
        assert_eq!(reply["signedXmlSha256"], *digest);
        let route = format!(
            "/api/v1/companies/{A}/fiscal-documents/SANDBOX/invoices/{id}/artifacts/{entry}/download"
        );
        assert!(download(&independent, writer, &route, 200).await == bytes);
        let current = inventory();
        assert_eq!(
            current.len(),
            files.len() + if prior.is_some() { 1 } else { 2 }
        );
        for (name, old) in files {
            assert_eq!(current[&name], old);
        }
        println!(
            "VB {state} {id} {artifact} attempts 3->4, concurrent and replay identical, unsigned {}, signed {digest}",
            reply["unsignedXmlSha256"]
        );
    }
    independent.close().await;
}

pub(super) async fn mr_failure(db: &PgPool, writer: &App, target: Target, id: Uuid) {
    exec(
        db,
        "ALTER TABLE receiver_artifacts ADD CONSTRAINT vb_failure CHECK(false) NOT VALID",
    )
    .await;
    let rows = snapshot(db).await;
    let files = inventory();
    let signed = successes(db).await;
    assert_eq!(
        sign(db, &writer.headers, target, Kind::Accept, id)
            .await
            .err()
            .unwrap()
            .status,
        503
    );
    unchanged(db, rows, files, signed).await;
    exec(
        db,
        "ALTER TABLE receiver_artifacts DROP CONSTRAINT vb_failure",
    )
    .await;
    println!("VB SQL rollback MR {id}, no evidence or orphan files");
}

pub(super) async fn response_failure(
    db: &PgPool,
    target: Target,
    kind: Kind,
    id: Uuid,
    sequence: &str,
    response: &str,
) {
    let table = if kind == Kind::Invoice {
        "fiscal_artifacts"
    } else {
        "receiver_artifacts"
    };
    exec(
        db,
        &format!("BEGIN; SET LOCAL lock_timeout='5s'; ALTER TABLE {table} ADD CONSTRAINT vb_failure CHECK(false) NOT VALID; COMMIT"),
    )
    .await;
    let rows = snapshot(db).await;
    let files = inventory();
    let mut conn = db.acquire().await.unwrap();
    let err = record_response(
        &mut conn,
        TENANT.parse().unwrap(),
        target,
        kind,
        id,
        sequence,
        response,
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 503);
    assert_eq!(rows, snapshot(db).await);
    assert_eq!(inventory(), files);
    exec(
        db,
        &format!("BEGIN; SET LOCAL lock_timeout='5s'; ALTER TABLE {table} DROP CONSTRAINT vb_failure; COMMIT"),
    )
    .await;
    println!("VB SQL rollback response {id}, no evidence or orphan files");
}
