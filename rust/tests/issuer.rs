#![cfg(feature = "lab")]
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use axum::http::HeaderMap;
use billing_read::access::{
    Allowed, Decision, Denied, Environment, EnvironmentSecrets, Operation, Operation::*, Target,
    check,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const TENANT: &str = "11111111-0000-4000-a000-000000000001";
const FOREIGN: &str = "22222222-0000-4000-a000-000000000001";
const A: &str = "aaaaaaaa-0000-4000-a000-000000000001";
const B: &str = "bbbbbbbb-0000-4000-a000-000000000001";
const FE: &str = r#"<FacturaElectronica xmlns="https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/facturaElectronica"><Receptor><Identificacion><Tipo>02</Tipo><Numero>3101000001</Numero></Identificacion></Receptor></FacturaElectronica>"#;

struct App {
    id: Uuid,
    headers: HeaderMap,
}

type Outcome = Result<Allowed, Denied>;

async fn verify_event(
    db: &PgPool,
    app: &App,
    target: Target,
    op: Operation<'_>,
    outcome: &Outcome,
) {
    // The disposable lab has one connection and one sequential writer.
    let event: Value =
        sqlx::query_scalar("SELECT to_jsonb(a) FROM audit_logs a ORDER BY created_at DESC LIMIT 1")
            .fetch_one(db)
            .await
            .unwrap();
    safe(&event.to_string());
    let (action, scope) = match op {
        Invoice => ("invoice.create", "invoices:write"),
        CreditNote => ("credit-note.create", "credit-notes:write"),
        DebitNote => ("debit-note.create", "debit-notes:write"),
        Respond { .. } => ("receiver-message.create", "receiver-messages:write"),
        ReadReceiverMessage => ("receiver-message.read", "receiver-messages:read"),
        ReadInvoiceSubmission => ("invoice.submission.read", "invoices:write"),
        ReadInvoiceArtifact => ("invoice.artifact.read", "invoices:read"),
    };
    let (status, result, info) = match outcome {
        Ok(grant) => (200, "ALLOWED", &grant.readiness),
        Err(err) => (err.status, err.code.as_str(), &err.readiness),
    };
    let environment = match target.environment {
        Environment::Sandbox => "SANDBOX",
        Environment::Production => "PRODUCTION",
    };
    assert_eq!(event["event_class"], "SECURITY");
    if status == 401 || result == "INTEGRATION_PROFILE_NOT_AUTHORIZED" {
        assert_eq!(event["actor"], "anonymous");
        assert_eq!(event["api_key_id"], Value::Null);
    } else {
        assert_eq!(event["actor"], format!("api-key:{}", app.id));
        assert_eq!(event["api_key_id"], app.id.to_string());
    }
    assert_eq!(event["company_id"], target.company.to_string());
    assert_eq!(event["status_code"], status);
    assert_eq!(event["action"], format!("fiscal-access.{action}"));
    let meta = &event["metadata"];
    assert_eq!(meta["environment"], environment);
    assert_eq!(meta["scope"], scope);
    assert_eq!(meta["result"], result);
    assert_eq!(
        meta["blockers"],
        json!(info.as_ref().map(|i| &i["reasonCodes"]))
    );
    assert_eq!(
        meta["warnings"],
        json!(info.as_ref().map(|i| &i["warnings"]))
    );
}

fn expect_readiness(outcome: Outcome, reasons: &[&str], warnings: &[&str]) {
    let info = if reasons.is_empty() {
        outcome.unwrap().readiness.unwrap()
    } else {
        let failure = outcome.unwrap_err();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.code, "FISCAL_ISSUANCE_BLOCKED");
        failure.readiness.unwrap()
    };
    assert_eq!(info["readyToIssue"], reasons.is_empty());
    assert_eq!(info["reasonCodes"], json!(reasons));
    assert_eq!(info["warnings"], json!(warnings));
}

fn safe(text: &str) {
    for marker in [
        "bk_",
        "argon2",
        "private-marker-",
        "fiscal-certs/",
        "hacienda-conn/",
        "310100000",
        "FacturaElectronica",
        "pkcs12Base64",
        "password",
        "postgresql:",
    ] {
        assert!(!text.contains(marker), "Unsafe output");
    }
}

fn denied(outcome: Outcome, status: u16, code: &str) {
    let e = outcome.unwrap_err();
    assert_eq!(e.status, status);
    assert_eq!(e.code, code);
    assert!(e.readiness.is_none());
}

fn blocked(outcome: Outcome, reason: &str) {
    let e = outcome.unwrap_err();
    assert_eq!(e.status, 422);
    assert_eq!(e.code, "FISCAL_ISSUANCE_BLOCKED");
    let info = e.readiness.unwrap();
    assert_eq!(info["readyToIssue"], false);
    assert!(
        info["reasonCodes"]
            .as_array()
            .unwrap()
            .contains(&json!(reason)),
        "expected {reason}, got {info}"
    );
}

async fn app(db: &PgPool, tenant: &str, company: Uuid, env: &str, scopes: &[&str]) -> App {
    let id = Uuid::new_v4();
    let prefix = id.simple().to_string()[..12].to_string();
    let raw = format!(
        "bk_{}_{prefix}_{}",
        env.to_lowercase(),
        Uuid::new_v4().simple()
    );
    let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes()).unwrap();
    let hash = Argon2::default()
        .hash_password(raw.as_bytes(), &salt)
        .unwrap()
        .to_string();
    sqlx::query(
        "INSERT INTO api_keys (id,tenant_id,name,environment,key_prefix,key_hash,scopes,updated_at)
        VALUES ($1,$2,'Synthetic',$3::text::\"ApiKeyEnv\",$4,$5,$6,now())",
    )
    .bind(id)
    .bind(Uuid::parse_str(tenant).unwrap())
    .bind(env)
    .bind(prefix)
    .bind(hash)
    .bind(scopes)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO api_key_companies (api_key_id,company_id) VALUES ($1,$2)")
        .bind(id)
        .bind(company)
        .execute(db)
        .await
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", raw.parse().unwrap());
    headers.insert(
        "x-correlation-id",
        "private-marker-ignored".parse().unwrap(),
    );
    headers.insert("x-tenant-id", FOREIGN.parse().unwrap());
    App { id, headers }
}

async fn setup() -> PgPool {
    let url = std::env::var("QX_TEST_DB").unwrap();
    let (_, database) = url
        .split_once("@Qx-Suite:5432/billing_p0_qx")
        .expect("Qx-Suite");
    let suffix = database.strip_suffix("_test").unwrap();
    assert!(suffix.len() == 12 && suffix.bytes().all(|c| c.is_ascii_hexdigit()));
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("disposable DB");
    let safe: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM billing_test_safety.marker
        WHERE database_name=current_database() AND role_name=current_user AND expires_at > now()
        AND run_token_hash=encode(sha256(convert_to($1,'UTF8')),'hex'))",
    )
    .bind(std::env::var("QX_TEST_TOKEN").unwrap())
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(safe);
    sqlx::raw_sql(include_str!("issuer.sql"))
        .execute(&db)
        .await
        .unwrap();
    db
}

async fn series(db: &PgPool, kind: &str) {
    sqlx::query("INSERT INTO fiscal_sequences (id,tenant_id,company_id,environment,branch_code,
        terminal_code,document_type,next_value,last_assigned,updated_at)
        SELECT gen_random_uuid(),tenant_id,company_id,environment,branch_code,terminal_code,
        $1::text::\"FiscalDocumentType\",7,6,now() FROM fiscal_issuance_points WHERE environment='SANDBOX'")
        .bind(kind).execute(db).await.unwrap();
}

#[tokio::test]
async fn issuer_access() {
    let db = setup().await;
    let a = Target {
        company: Uuid::parse_str(A).unwrap(),
        environment: Environment::Sandbox,
    };
    let b = Target {
        company: Uuid::parse_str(B).unwrap(),
        ..a
    };
    let live = Target {
        environment: Environment::Production,
        ..a
    };
    let seller = app(&db, TENANT, a.company, "TEST", &["invoices:write"]).await;
    let buyer = app(&db, TENANT, b.company, "TEST", &["receiver-messages:write"]).await;
    let other = app(&db, FOREIGN, a.company, "TEST", &["invoices:write"]).await;
    let production = app(
        &db,
        TENANT,
        a.company,
        "LIVE",
        &["invoices:write", "credit-notes:write"],
    )
    .await;
    let mut calls = 0_i64;
    macro_rules! request {
        ($app:expr, $target:expr, $operation:expr) => {{
            calls += 1;
            let (target, operation) = ($target, $operation);
            let result = check(&db, &$app.headers, target, operation, &EnvironmentSecrets).await;
            safe(&format!("{result:?}"));
            verify_event(&db, &$app, target, operation, &result).await;
            result
        }};
    }
    macro_rules! change {
        ($sql:expr) => {{
            let n = sqlx::raw_sql($sql)
                .execute(&db)
                .await
                .unwrap()
                .rows_affected();
            assert!(n > 0, "fixture not changed");
        }};
    }
    let initial = request!(seller, a, Invoice).unwrap();
    assert_eq!(initial.tenant.to_string(), TENANT);
    assert_eq!(initial.actor, seller.id);
    let info = initial.readiness.unwrap();
    assert_eq!(info["readyToIssue"], true);
    assert_eq!(info["environment"], "SANDBOX");
    assert_eq!(info["companyId"], A);
    assert_eq!(info["warnings"], json!([]));
    assert_eq!(info["reasonCodes"], json!([]));
    chrono::DateTime::parse_from_rfc3339(info["checkedAt"].as_str().unwrap()).unwrap();
    denied(
        request!(other, a, Invoice),
        403,
        "API_KEY_COMPANY_NOT_AUTHORIZED",
    );
    denied(
        request!(seller, b, Invoice),
        403,
        "API_KEY_COMPANY_NOT_AUTHORIZED",
    );
    denied(
        request!(
            seller,
            Target {
                company: Uuid::new_v4(),
                ..a
            },
            Invoice
        ),
        403,
        "API_KEY_COMPANY_NOT_AUTHORIZED",
    );
    denied(
        request!(seller, live, Invoice),
        403,
        "API_KEY_ENVIRONMENT_NOT_AUTHORIZED",
    );
    denied(
        request!(production, a, Invoice),
        403,
        "API_KEY_ENVIRONMENT_NOT_AUTHORIZED",
    );
    request!(production, live, Invoice).unwrap();
    denied(
        request!(production, live, CreditNote),
        403,
        "FISCAL_ISSUANCE_BLOCKED",
    );
    denied(request!(seller, a, CreditNote), 403, "INSUFFICIENT_SCOPE");
    denied(request!(seller, a, DebitNote), 403, "INSUFFICIENT_SCOPE");
    request!(seller, a, ReadInvoiceSubmission).unwrap();
    denied(
        request!(seller, a, ReadInvoiceArtifact),
        403,
        "INSUFFICIENT_SCOPE",
    );
    change!("UPDATE companies SET status='INACTIVE'");
    denied(request!(seller, a, Invoice), 403, "COMPANY_INACTIVE");
    change!("UPDATE companies SET status='ACTIVE'; UPDATE tenants SET status='SUSPENDED'");
    denied(request!(seller, a, Invoice), 403, "TENANT_INACTIVE");
    change!("UPDATE tenants SET status='ACTIVE'");
    sqlx::query("SET TIME ZONE 'Asia/Tokyo'")
        .execute(&db)
        .await
        .unwrap();
    for (values, status, code) in [
        (
            "expires_at=now()-interval '1 minute'",
            401,
            "API_KEY_EXPIRED",
        ),
        ("expires_at=NULL, status='EXPIRED'", 401, "API_KEY_EXPIRED"),
        ("status='REVOKED'", 401, "API_KEY_REVOKED"),
        ("status='ACTIVE',revoked_at=now()", 401, "API_KEY_REVOKED"),
        (
            "revoked_at=NULL,integration_profile='billing-consumer-v2'",
            403,
            "INTEGRATION_PROFILE_NOT_AUTHORIZED",
        ),
        (
            "integration_profile=NULL, scopes=ARRAY['invoices:read']",
            403,
            "INSUFFICIENT_SCOPE",
        ),
    ] {
        change!(&format!(
            "UPDATE api_keys SET {values} WHERE id='{}'",
            seller.id
        ));
        denied(request!(seller, a, Invoice), status, code);
    }
    sqlx::query("SET TIME ZONE 'UTC'")
        .execute(&db)
        .await
        .unwrap();
    request!(seller, a, ReadInvoiceArtifact).unwrap();
    denied(
        request!(seller, a, ReadInvoiceSubmission),
        403,
        "INSUFFICIENT_SCOPE",
    );
    change!(&format!(
        "UPDATE api_keys SET status='REVOKED' WHERE id='{}'",
        seller.id
    ));
    let rotated = app(
        &db,
        TENANT,
        a.company,
        "TEST",
        &["invoices:write", "credit-notes:write", "debit-notes:write"],
    )
    .await;
    denied(
        request!(seller, a, ReadInvoiceArtifact),
        401,
        "API_KEY_REVOKED",
    );
    assert_eq!(request!(rotated, a, Invoice).unwrap().actor, rotated.id);
    println!(
        "03-A: identity, status, assignments, v2, rotation, TEST/LIVE, FE scopes OK ({calls})"
    );

    blocked(
        request!(rotated, a, CreditNote),
        "FISCAL_SEQUENCE_NOT_FOUND",
    );
    series(&db, "CREDIT_NOTE").await;
    request!(rotated, a, CreditNote).unwrap();
    blocked(request!(rotated, a, DebitNote), "FISCAL_SEQUENCE_NOT_FOUND");
    series(&db, "DEBIT_NOTE").await;
    request!(rotated, a, DebitNote).unwrap();

    // VA. Only one field changes at a time, with the same synthetic key,
    // certificate, secrets, assignment and sequence throughout.
    let before_va = calls;
    change!("UPDATE company_fiscal_profiles SET otras_senas='Street'");
    expect_readiness(request!(rotated, a, Invoice), &[], &[]);
    for (invalid, restored) in [
        ("otras_senas=repeat(chr(9),5)", "otras_senas='Street'"),
        ("otras_senas='     '", "otras_senas='Street'"),
        ("otras_senas=' Main'||chr(160)", "otras_senas='Street'"),
        (
            "otras_senas=repeat(chr(128512),126)",
            "otras_senas='Street'",
        ),
        ("barrio=chr(9)||'Zona'", "barrio=NULL"),
        ("barrio=repeat(chr(128512),26)", "barrio=NULL"),
        (
            "email='a..b@example.invalid'",
            "email='lab@example.invalid'",
        ),
        ("email='a@example..invalid'", "email='lab@example.invalid'"),
    ] {
        change!(&format!("UPDATE company_fiscal_profiles SET {invalid}"));
        expect_readiness(
            request!(rotated, a, Invoice),
            &["COMPANY_FISCAL_PROFILE_INCOMPLETE"],
            &[],
        );
        change!(&format!("UPDATE company_fiscal_profiles SET {restored}"));
        expect_readiness(request!(rotated, a, Invoice), &[], &[]);
    }
    for (valid, restored) in [
        (
            "otras_senas=' '||chr(128512)||'abc'",
            "otras_senas='Street'",
        ),
        ("otras_senas=repeat('A',250)", "otras_senas='Street'"),
        ("barrio=chr(65279)||'Norte'||chr(9)", "barrio=NULL"),
        ("barrio=repeat('B',50)", "barrio=NULL"),
        (
            "email=chr(9)||'a.b+test''s@a-b.example.cr'||chr(160)",
            "email='lab@example.invalid'",
        ),
        (
            "email=repeat('a',144)||'@example.invalid'",
            "email='lab@example.invalid'",
        ),
    ] {
        change!(&format!("UPDATE company_fiscal_profiles SET {valid}"));
        expect_readiness(request!(rotated, a, Invoice), &[], &[]);
        change!(&format!("UPDATE company_fiscal_profiles SET {restored}"));
    }
    for reason in [
        "DEFAULT_ECONOMIC_ACTIVITY_INVALID",
        "DEFAULT_ECONOMIC_ACTIVITY_MISSING",
    ] {
        if reason == "DEFAULT_ECONOMIC_ACTIVITY_MISSING" {
            change!("UPDATE company_fiscal_profiles SET default_economic_activity_id=NULL");
            expect_readiness(request!(rotated, a, Invoice), &[], &[]);
        }
        change!("UPDATE company_economic_activities SET code=repeat(chr(9),6)");
        expect_readiness(request!(rotated, a, Invoice), &[reason], &[]);
        change!("UPDATE company_economic_activities SET code='9609.0'");
        expect_readiness(request!(rotated, a, Invoice), &[], &[]);
    }
    change!("UPDATE company_fiscal_profiles p SET default_economic_activity_id=a.id
        FROM company_economic_activities a WHERE a.company_id=p.company_id AND a.tenant_id=p.tenant_id");
    expect_readiness(request!(rotated, a, Invoice), &[], &[]);
    println!(
        "03-R1-A VA: {} decisions with matching SECURITY events",
        calls - before_va
    );

    // VB. A failed verification updates the status alone in v1.
    let before_vb = calls;
    let missing = ["TAXPAYER_VALIDATION_MISSING"];
    let stale = "ECONOMIC_ACTIVITY_VERIFICATION_STALE";
    for omiso in [false, true] {
        change!(&format!(
            "UPDATE companies SET hacienda_moroso=true,hacienda_omiso={omiso},
                hacienda_verified_at=now()-interval '31 days'"
        ));
        let mut warnings = vec!["TAXPAYER_MOROSO"];
        if omiso {
            warnings.push("TAXPAYER_OMISO");
        }
        warnings.push(stale);
        expect_readiness(request!(rotated, a, Invoice), &[], &warnings);
        change!("UPDATE companies SET hacienda_verification_status='ERROR'");
        expect_readiness(request!(rotated, a, Invoice), &missing, &[]);
        change!("UPDATE companies SET hacienda_verification_status='VERIFIED'");
        expect_readiness(request!(rotated, a, Invoice), &[], &warnings);
    }
    for status in ["NULL", "'NOT_FOUND'", "'UNAVAILABLE'", "'SKIPPED'"] {
        change!(&format!(
            "UPDATE companies SET hacienda_verification_status={status}"
        ));
        expect_readiness(request!(rotated, a, Invoice), &missing, &[]);
    }
    change!(
        "UPDATE companies SET hacienda_verification_status='VERIFIED',hacienda_moroso=false,hacienda_omiso=false"
    );
    expect_readiness(request!(rotated, a, Invoice), &[], &[stale]);
    change!("UPDATE companies SET hacienda_verified_at=now(),hacienda_omiso=true");
    expect_readiness(request!(rotated, a, Invoice), &[], &["TAXPAYER_OMISO"]);
    change!("UPDATE companies SET hacienda_moroso=true,hacienda_omiso=false");
    expect_readiness(request!(rotated, a, Invoice), &[], &["TAXPAYER_MOROSO"]);
    change!("UPDATE companies SET hacienda_moroso=false");
    expect_readiness(request!(rotated, a, Invoice), &[], &[]);
    change!("UPDATE companies SET hacienda_verified_at=NULL");
    expect_readiness(request!(rotated, a, Invoice), &missing, &[]);
    change!("UPDATE companies SET hacienda_verified_at=now(),hacienda_tax_situation='Inactivo'");
    expect_readiness(request!(rotated, a, Invoice), &["TAXPAYER_NOT_ACTIVE"], &[]);
    change!(
        "UPDATE companies SET hacienda_tax_situation='Inscrito',hacienda_moroso=true,
        hacienda_verified_at=now()-interval '31 days'"
    );
    change!("UPDATE fiscal_signing_certificates SET active_from=now()+interval '1 hour'");
    expect_readiness(
        request!(rotated, a, Invoice),
        &["CERTIFICATE_NOT_YET_VALID"],
        &["TAXPAYER_MOROSO", stale],
    );
    change!("UPDATE fiscal_signing_certificates SET active_from=now()");
    expect_readiness(
        request!(rotated, a, Invoice),
        &[],
        &["TAXPAYER_MOROSO", stale],
    );
    println!(
        "03-R1-B VB: {} decisions with matching SECURITY events",
        calls - before_vb
    );

    change!(
        "UPDATE companies SET hacienda_moroso=true,hacienda_omiso=true,hacienda_verified_at=now()-interval '31 days'"
    );
    assert_eq!(
        request!(rotated, a, Invoice).unwrap().readiness.unwrap()["warnings"],
        json!([
            "TAXPAYER_MOROSO",
            "TAXPAYER_OMISO",
            "ECONOMIC_ACTIVITY_VERIFICATION_STALE"
        ])
    );
    change!(
        "UPDATE companies SET hacienda_moroso=false,hacienda_omiso=false,hacienda_verified_at=now()"
    );

    for (table, invalid, restore, reason) in [
        (
            "company_fiscal_profiles",
            "email='   '",
            "email='lab@example.invalid'",
            "COMPANY_FISCAL_PROFILE_INCOMPLETE",
        ),
        (
            "companies",
            "hacienda_verification_status='ERROR'",
            "hacienda_verification_status='VERIFIED'",
            "TAXPAYER_VALIDATION_MISSING",
        ),
        (
            "companies",
            "hacienda_tax_situation='Inactivo'",
            "hacienda_tax_situation='Inscrito'",
            "TAXPAYER_NOT_ACTIVE",
        ),
        (
            "company_economic_activities",
            "billing_enabled=false",
            "billing_enabled=true",
            "DEFAULT_ECONOMIC_ACTIVITY_INVALID",
        ),
        (
            "company_economic_activities",
            "hacienda_status='I'",
            "hacienda_status='A'",
            "DEFAULT_ECONOMIC_ACTIVITY_INVALID",
        ),
        (
            "fiscal_issuance_points",
            "is_default=false",
            "is_default=true",
            "ISSUANCE_POINT_MISSING",
        ),
        (
            "fiscal_branches",
            "active=false",
            "active=true",
            "ISSUANCE_POINT_MISSING",
        ),
        (
            "fiscal_terminals",
            "active=false",
            "active=true",
            "ISSUANCE_POINT_MISSING",
        ),
        (
            "fiscal_sequences",
            "next_value=6",
            "next_value=7",
            "FISCAL_SEQUENCE_INVALID",
        ),
        (
            "fiscal_sequences",
            "next_value=10000000000",
            "next_value=7",
            "FISCAL_SEQUENCE_EXHAUSTED",
        ),
        (
            "hacienda_connections",
            "status='DISABLED'",
            "status='CONNECTED'",
            "HACIENDA_CREDENTIALS_MISSING",
        ),
        (
            "hacienda_connections",
            "secret_reference=secret_reference||'/'||gen_random_uuid()",
            "secret_reference='hacienda-conn/'||company_id||'/'||environment",
            "HACIENDA_CREDENTIALS_MISSING",
        ),
        (
            "fiscal_signing_certificates",
            "status='DISABLED'",
            "status='ACTIVE'",
            "ACTIVE_CERTIFICATE_MISSING",
        ),
        (
            "fiscal_signing_certificates",
            "valid_to=now()",
            "valid_to=now()+interval '1 day'",
            "CERTIFICATE_EXPIRED",
        ),
        (
            "fiscal_signing_certificates",
            "valid_from=now()+interval '1 hour'",
            "valid_from=now()-interval '1 day'",
            "CERTIFICATE_NOT_YET_VALID",
        ),
        (
            "fiscal_signing_certificates",
            "valid_from=NULL",
            "valid_from=now()-interval '1 day'",
            "CERTIFICATE_VALIDITY_UNVERIFIED",
        ),
        (
            "fiscal_signing_certificates",
            "extracted_identity_type='04'",
            "extracted_identity_type='02'",
            "CERTIFICATE_IDENTITY_MISMATCH",
        ),
        (
            "fiscal_signing_certificates",
            "extracted_identity_type=NULL",
            "extracted_identity_type='02'",
            "CERTIFICATE_IDENTITY_UNVERIFIED",
        ),
        (
            "fiscal_signing_certificates",
            "extracted_identity_number='3101000002'",
            "extracted_identity_number=(SELECT identification_number FROM companies WHERE id=company_id)",
            "CERTIFICATE_IDENTITY_MISMATCH",
        ),
        (
            "fiscal_signing_certificates",
            "password_secret_reference='bad'",
            "password_secret_reference='fiscal-certs/'||company_id||'/'||lower(environment::text)||'/pin-'||repeat('a',64)",
            "FISCAL_SIGNING_CERTIFICATE_SECRET_UNAVAILABLE",
        ),
        (
            "fiscal_signing_certificates",
            "fingerprint_sha256=repeat('b',64),certificate_secret_reference=replace(certificate_secret_reference,repeat('a',64),repeat('b',64)),password_secret_reference=replace(password_secret_reference,repeat('a',64),repeat('b',64))",
            "fingerprint_sha256=repeat('a',64),certificate_secret_reference=replace(certificate_secret_reference,repeat('b',64),repeat('a',64)),password_secret_reference=replace(password_secret_reference,repeat('b',64),repeat('a',64))",
            "FISCAL_SIGNING_CERTIFICATE_SECRET_UNAVAILABLE",
        ),
    ] {
        change!(&format!("UPDATE {table} SET {invalid}"));
        blocked(request!(rotated, a, Invoice), reason);
        change!(&format!("UPDATE {table} SET {restore}"));
    }
    change!(
        "UPDATE hacienda_connections SET secret_reference=secret_reference||'/00000000-0000-4000-a000-000000000099',updated_at=clock_timestamp()"
    );
    request!(rotated, a, Invoice).unwrap();
    println!(
        "03-B: profile, taxpayer, verified activity, point, sequences, secrets, certificates, warnings OK ({calls})"
    );

    let accept = Respond {
        decision: Decision::Accept,
        invoice_xml: FE,
    };
    denied(request!(rotated, a, accept), 403, "INSUFFICIENT_SCOPE");
    denied(
        request!(buyer, a, accept),
        403,
        "API_KEY_COMPANY_NOT_AUTHORIZED",
    );
    denied(request!(buyer, b, accept), 422, "RECEIVER_MISMATCH");
    denied(
        request!(buyer, b, ReadReceiverMessage),
        403,
        "INSUFFICIENT_SCOPE",
    );
    denied(
        request!(buyer, live, accept),
        403,
        "API_KEY_ENVIRONMENT_NOT_AUTHORIZED",
    );
    change!(&format!(
        "INSERT INTO api_key_companies(api_key_id,company_id) VALUES ('{}','{A}')",
        buyer.id
    ));
    for xml in [
        "<FacturaElectronica/>".to_string(),
        "<malformed".to_string(),
        format!("<!DOCTYPE FacturaElectronica>{FE}"),
        FE.replace("02</Tipo>", "04</Tipo>"),
        FE.replace("</Receptor>", "</Receptor><Receptor/>"),
        FE.replace("</Numero>", "</Numero><Numero>3101000001</Numero>"),
        FE.replace("v4.4", "v4.3"),
    ] {
        denied(
            request!(
                buyer,
                a,
                Respond {
                    decision: Decision::Accept,
                    invoice_xml: &xml
                }
            ),
            422,
            "RECEIVER_MISMATCH",
        );
    }
    // First use the untouched reference enum. Only synthetic series are
    // introduced below to verify forward compatibility before migration 04.
    for (decision, kind) in [
        (Decision::Accept, "RECEIVER_ACCEPT"),
        (Decision::Partial, "RECEIVER_PARTIAL"),
        (Decision::Reject, "RECEIVER_REJECT"),
    ] {
        let op = Respond {
            decision,
            invoice_xml: FE,
        };
        blocked(request!(buyer, a, op), "FISCAL_SEQUENCE_NOT_FOUND");
        sqlx::raw_sql(&format!(
            "ALTER TYPE \"FiscalDocumentType\" ADD VALUE '{kind}'"
        ))
        .execute(&db)
        .await
        .unwrap();
        series(&db, kind).await;
        request!(buyer, a, op).unwrap();
    }
    let second = FE.replace("3101000001", "3101000002");
    request!(
        buyer,
        b,
        Respond {
            decision: Decision::Accept,
            invoice_xml: &second
        }
    )
    .unwrap();
    let reader = app(&db, TENANT, a.company, "TEST", &["receiver-messages:read"]).await;
    denied(request!(reader, a, accept), 403, "INSUFFICIENT_SCOPE");

    // VC. The test-only series now exist and both companies are assigned.
    let before_vc = calls;
    let comment = FE.replace("<Receptor>", "<!--compra--><Receptor>");
    let cdata = FE.replace(
        "<Receptor>",
        "<Receptor><Nombre><![CDATA[Compra]]></Nombre>",
    );
    let variants = [FE, &comment, &cdata];
    for invoice_xml in variants {
        let op = Respond {
            decision: Decision::Accept,
            invoice_xml,
        };
        expect_readiness(request!(buyer, a, op), &[], &[]);
    }
    denied(
        request!(
            buyer,
            a,
            Respond {
                decision: Decision::Accept,
                invoice_xml: &second
            }
        ),
        422,
        "RECEIVER_MISMATCH",
    );
    for invoice_xml in variants {
        let op = Respond {
            decision: Decision::Accept,
            invoice_xml,
        };
        denied(request!(rotated, a, op), 403, "INSUFFICIENT_SCOPE");
        denied(request!(reader, a, op), 403, "INSUFFICIENT_SCOPE");
    }
    let padding = " ".repeat(1_048_576 - FE.len() - 7);
    let at_limit = format!("<!--{padding}-->{FE}");
    let too_large = at_limit.replacen(' ', "á", 1);
    assert_eq!(at_limit.len(), 1_048_576);
    assert_eq!(too_large.len(), 1_048_577);
    expect_readiness(
        request!(
            buyer,
            a,
            Respond {
                decision: Decision::Accept,
                invoice_xml: &at_limit
            }
        ),
        &[],
        &[],
    );
    for xml in [
        too_large,
        format!("{FE}\0"),
        format!("<!--compra--><!DOCTYPE FacturaElectronica>{FE}"),
        format!("<!DOCTYPE FacturaElectronica [<!ENTITY sample 'value'>]>{FE}"),
        format!("<!ENTITY sample 'value'>{FE}"),
        comment.replace("3101000001", "3101000002"),
        cdata.replace("v4.4", "v4.3"),
        FE.replace("<Receptor>", "<Receptor><Identificacion/>"),
        FE.replace(
            "<Receptor>",
            "<Receptor><Identificacion><Tipo>02</Tipo><Numero>3101000001</Numero></Identificacion>",
        ),
        FE.replace("<Receptor>", "<Receptor><Razon>")
            .replace("</Receptor>", "</Razon></Receptor>"),
        FE.replace("<Receptor>", "<!--compra<Receptor>"),
        FE.replace("<Receptor>", "<Receptor><![CDATA[malformed"),
    ] {
        denied(
            request!(
                buyer,
                a,
                Respond {
                    decision: Decision::Accept,
                    invoice_xml: &xml
                }
            ),
            422,
            "RECEIVER_MISMATCH",
        );
    }
    let malformed = Respond {
        decision: Decision::Accept,
        invoice_xml: "<invalid",
    };
    denied(
        request!(buyer, live, malformed),
        403,
        "API_KEY_ENVIRONMENT_NOT_AUTHORIZED",
    );
    denied(
        request!(
            buyer,
            Target {
                company: Uuid::new_v4(),
                ..a
            },
            malformed
        ),
        403,
        "API_KEY_COMPANY_NOT_AUTHORIZED",
    );
    denied(request!(reader, a, malformed), 403, "INSUFFICIENT_SCOPE");
    println!(
        "03-R1-C VC: {} decisions with matching SECURITY events, V6 = 200/200/200/422",
        calls - before_vc
    );

    change!("DELETE FROM fiscal_signing_certificates WHERE environment='SANDBOX'");
    blocked(request!(buyer, a, accept), "ACTIVE_CERTIFICATE_MISSING");
    request!(reader, a, ReadReceiverMessage).unwrap();
    request!(rotated, a, ReadInvoiceSubmission).unwrap();
    request!(production, live, Invoice).unwrap();
    change!(
        "DELETE FROM hacienda_connections WHERE environment='SANDBOX'; DELETE FROM company_fiscal_profiles; DELETE FROM company_economic_activities"
    );
    let failure = request!(rotated, a, Invoice).unwrap_err();
    let info = failure.readiness.unwrap();
    for code in [
        "HACIENDA_CONNECTION_MISSING",
        "HACIENDA_CREDENTIALS_MISSING",
        "FISCAL_PROFILE_MISSING",
        "ECONOMIC_ACTIVITY_MISSING",
        "DEFAULT_ECONOMIC_ACTIVITY_MISSING",
        "ACTIVE_CERTIFICATE_MISSING",
    ] {
        assert!(
            info["reasonCodes"]
                .as_array()
                .unwrap()
                .contains(&json!(code))
        );
    }
    println!(
        "03-D: FE-only, MR read/write, original receiver, 05/06/07, expired setup and historical checks OK ({calls})"
    );
    let events: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(a) FROM audit_logs a")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(events.len() as i64, calls);
    for e in &events {
        safe(&e.to_string());
        assert_eq!(e["event_class"], "SECURITY");
        assert!(e["action"].as_str().unwrap().starts_with("fiscal-access."));
        if let Some(id) = e["api_key_id"].as_str() {
            assert_eq!(e["actor"], format!("api-key:{id}"));
        } else {
            assert_eq!(e["actor"], "anonymous");
            assert_ne!(e["status_code"], 200);
        }
    }
    assert!(
        events
            .iter()
            .any(|e| e["api_key_id"] == seller.id.to_string()
                && e["metadata"]["result"] == "INSUFFICIENT_SCOPE")
    );
    let versions: std::collections::HashSet<_> = events
        .iter()
        .filter(|e| {
            e["api_key_id"] == rotated.id.to_string()
                && e["action"] == "fiscal-access.invoice.create"
                && e["status_code"] == 200
        })
        .filter_map(|e| e["metadata"]["settings"]["connectionVersion"].as_str())
        .collect();
    assert!(versions.len() >= 2);
    let clean: bool = sqlx::query_scalar("SELECT NOT EXISTS (SELECT FROM fiscal_documents) AND NOT EXISTS
        (SELECT FROM fiscal_submissions) AND NOT EXISTS (SELECT FROM fiscal_sequences WHERE next_value<>7 OR last_assigned<>6)").fetch_one(&db).await.unwrap();
    assert!(clean);
    sqlx::raw_sql(
        "ALTER TABLE audit_logs ADD CONSTRAINT simulate_audit_failure CHECK (false) NOT VALID",
    )
    .execute(&db)
    .await
    .unwrap();
    denied(
        check(
            &db,
            &production.headers,
            live,
            ReadInvoiceSubmission,
            &EnvironmentSecrets,
        )
        .await,
        503,
        "SERVICE_UNAVAILABLE",
    );
    println!(
        "03-C: {calls} safe events, permission and credential changes, audit outage fail-closed, zero documents, submissions or reservations"
    );
    db.close().await;
}
