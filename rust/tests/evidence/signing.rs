use super::*;
use billing_read::{
    access::{Environment, Target},
    emission::{
        signing::{activate, record_response, sign},
        xml::{Kind, prepare},
    },
};
use sha2::{Digest, Sha256};
#[path = "preparation.rs"]
pub(super) mod preparation;
#[path = "resume.rs"]
mod resume;

fn fixture(name: &str) -> String {
    std::env::var(format!("QX_{name}")).unwrap()
}

fn inventory() -> BTreeMap<std::ffi::OsString, (usize, String)> {
    std::fs::read_dir(std::env::var_os("LOCAL_STORAGE_PATH").unwrap())
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let bytes = std::fs::read(entry.path()).unwrap();
            (
                entry.file_name(),
                (bytes.len(), format!("{:x}", Sha256::digest(bytes))),
            )
        })
        .collect()
}

async fn invalid_invoices(db: &PgPool, writer: &App, target: Target) {
    for (n, expected) in [
        (11, "SUPPLIER_SIGNATURE_MISSING"),
        (12, "SUPPLIER_SIGNATURE_INVALID"),
        (13, "SUPPLIER_IDENTITY_MISMATCH"),
        (14, "SUPPLIER_CERTIFICATE_UNTRUSTED"),
    ] {
        // All four invoices agree with the simulated acceptance and the buyer.
        // The authorization, job and sequence are committed before the signer runs.
        let order = message("ACCEPT", n);
        let reply = expect(
            request(
                db,
                writer,
                "receiver-messages",
                &Uuid::new_v4().to_string(),
                &order,
            )
            .await,
            202,
        );
        let id = reply["operationId"].as_str().unwrap().parse().unwrap();
        let stored:Value=sqlx::query_scalar("SELECT order_body FROM receiver_messages WHERE id=$1 AND delivery_status='QUEUED' AND hacienda_status='UNKNOWN'")
            .bind(id).fetch_one(db).await.unwrap();
        assert!(stored == order);
        let files = inventory();
        let mut before = snapshot(db).await;
        let err = sign(db, &writer.headers, target, Kind::Accept, id)
            .await
            .err()
            .unwrap();
        assert_eq!((err.status, err.code.as_str()), (422, expected));
        assert_eq!(inventory(), files);
        let mut after = snapshot(db).await;
        assert_eq!(
            after.remove("audit_logs").unwrap().0,
            before.remove("audit_logs").unwrap().0 + 1
        );
        assert_eq!(before, after);
        let code:String=sqlx::query_scalar("SELECT metadata->>'result' FROM audit_logs WHERE action='fiscal-xml.signing-rejected' AND resource=$1")
            .bind(id.to_string()).fetch_one(db).await.unwrap();
        assert_eq!(code, expected);
        println!(
            "VA {id} 422 {code}, unchanged files, fiscal rows, jobs and attempts, one local failure audit"
        );
    }
}

async fn download(db: &PgPool, app: &App, path: &str, status: u16) -> Vec<u8> {
    let mut req = Request::builder().uri(path).body(Body::empty()).unwrap();
    *req.headers_mut() = app.headers.clone();
    let reply = router(db.clone()).oneshot(req).await.unwrap();
    assert_eq!(reply.status().as_u16(), status);
    assert_eq!(reply.headers()["cache-control"], "no-store");
    if status == 200 {
        assert_eq!(reply.headers()["content-type"], "application/xml");
        assert!(
            reply.headers()["content-disposition"]
                .to_str()
                .unwrap()
                .starts_with("attachment; filename=\"506")
        );
    }
    to_bytes(reply.into_body(), 1_048_576)
        .await
        .unwrap()
        .to_vec()
}

pub async fn check(db: &PgPool, writer: &App, wrong: &App) {
    let tenant = Uuid::parse_str(TENANT).unwrap();
    let target = Target {
        company: A.parse().unwrap(),
        environment: Environment::Sandbox,
    };
    let buyer = target.company;
    let reader = app(
        db,
        TENANT,
        buyer,
        "TEST",
        &[
            "invoices:read",
            "credit-notes:read",
            "debit-notes:read",
            "receiver-messages:read",
        ],
    )
    .await;
    let blind = app(
        db,
        TENANT,
        buyer,
        "TEST",
        &["invoices:write", "receiver-messages:write"],
    )
    .await;
    let root = format!("/api/v1/companies/{A}/fiscal-documents/SANDBOX");
    let legacy = format!("{root}/invoices/{}/artifacts", fixture("ID"));
    let entries = expect(request(db, &reader, &legacy, "", &Value::Null).await, 200);
    let path = format!("{legacy}/{}/download", entries[0]["id"].as_str().unwrap());
    assert!(download(db, &reader, &path, 200).await == include_bytes!("../sample.xml"));
    let legacy_file = std::path::PathBuf::from(std::env::var_os("LOCAL_STORAGE_PATH").unwrap())
        .join("sample.xml");
    let mut changed = include_bytes!("../sample.xml").to_vec();
    changed[1] ^= 1;
    std::fs::write(&legacy_file, changed).unwrap();
    download(db, &reader, &path, 503).await;
    std::fs::write(&legacy_file, include_bytes!("../sample.xml")).unwrap();
    let first = activate(db, tenant, target, &fixture("FIRST"))
        .await
        .unwrap();
    assert_eq!(
        activate(db, tenant, target, &fixture("FIRST"))
            .await
            .unwrap(),
        first
    );
    for (label, code) in [
        ("BAD_PIN", "CERTIFICATE_OR_PIN_INVALID"),
        ("OTHER", "CERTIFICATE_IDENTITY_MISMATCH"),
        ("EXPIRED", "CERTIFICATE_EXPIRED"),
        ("FUTURE", "CERTIFICATE_NOT_YET_VALID"),
        ("ABSENT", "FISCAL_SIGNING_CERTIFICATE_SECRET_UNAVAILABLE"),
    ] {
        let fp = if label == "ABSENT" {
            "b".repeat(64)
        } else {
            fixture(label)
        };
        let failure = activate(db, tenant, target, &fp).await.unwrap_err();
        assert_eq!(failure.code, code);
        let active:Uuid=sqlx::query_scalar("SELECT id FROM fiscal_signing_certificates WHERE company_id=$1 AND environment='SANDBOX' AND status='ACTIVE'")
            .bind(buyer).fetch_one(db).await.unwrap();
        assert_eq!(active, first);
        println!("06-A {label}: {code}, original still active");
    }
    let mut downloads = Vec::new();
    let mut certificate = first;
    // Even plausible ACTIVE records cannot make an expired P12, invalid
    // PIN or supplier's private material usable as the buyer.
    let message: Uuid = sqlx::query_scalar(
        "SELECT id FROM receiver_messages WHERE company_id=$1 AND decision='ACCEPT' LIMIT 1",
    )
    .bind(buyer)
    .fetch_one(db)
    .await
    .unwrap();
    for (label, code) in [
        ("OTHER", "CERTIFICATE_IDENTITY_MISMATCH"),
        ("BAD_PIN", "CERTIFICATE_OR_PIN_INVALID"),
        ("EXPIRED", "CERTIFICATE_EXPIRED"),
        ("FUTURE", "CERTIFICATE_NOT_YET_VALID"),
        ("FIRST", ""),
    ] {
        let base = format!("fiscal-certs/{buyer}/sandbox");
        let fp = fixture(label);
        sqlx::query("UPDATE fiscal_signing_certificates SET fingerprint_sha256=$2,certificate_secret_reference=$3,password_secret_reference=$4 WHERE id=$1")
          .bind(first).bind(&fp).bind(format!("{base}/cert-{fp}")).bind(format!("{base}/pin-{fp}")).execute(db).await.unwrap();
        if !code.is_empty() {
            let error = sign(db, &writer.headers, target, Kind::Accept, message)
                .await
                .err()
                .unwrap();
            assert_eq!(error.code, code);
            assert_eq!(
                count(db, "SELECT count(*) FROM receiver_artifacts").await,
                0
            );
            println!("06-A signing with {label}: {code}, zero evidence writes");
        }
    }
    invalid_invoices(db, writer, target).await;
    resume::check(db, writer, wrong, target, first).await;
    for (kind, ty, resource) in [
        (Kind::Invoice, "INVOICE", "invoices"),
        (Kind::Accept, "05", "receiver-messages"),
        (Kind::Partial, "06", "receiver-messages"),
        (Kind::Reject, "07", "receiver-messages"),
        (Kind::CreditNote, "CREDIT_NOTE", "credit-notes"),
        (Kind::DebitNote, "DEBIT_NOTE", "debit-notes"),
    ] {
        let mr = resource == "receiver-messages";
        let (id, key, seq): (Uuid, String, String) = if mr {
            sqlx::query_as("SELECT id,invoice_key,receiver_sequence FROM receiver_messages WHERE company_id=$1 AND receiver_sequence=$2")
                .bind(buyer).bind(format!("00100001{ty}0000000001")).fetch_one(db).await.unwrap()
        } else {
            sqlx::query_as("SELECT id,clave,consecutive FROM fiscal_documents WHERE company_id=$1 AND type::text=$2 AND idempotency_key=$3")
                .bind(buyer).bind(ty).bind(if ty=="INVOICE"{"mixed"}else{"sale"}).fetch_one(db).await.unwrap()
        };
        if kind == Kind::CreditNote {
            certificate = activate(db, tenant, target, &fixture("NEXT"))
                .await
                .unwrap();
            assert_ne!(certificate, first);
            let replaced:Uuid=sqlx::query_scalar("SELECT replaced_by_id FROM fiscal_signing_certificates WHERE id=$1 AND status='REPLACED'")
                .bind(first).fetch_one(db).await.unwrap();
            assert_eq!(replaced, certificate);
        }
        let original = prepare(db, &writer.headers, target, kind, id)
            .await
            .unwrap();
        assert_eq!(
            sign(db, &wrong.headers, target, kind, id)
                .await
                .err()
                .unwrap()
                .status,
            403
        );
        assert_eq!(
            sign(db, &reader.headers, target, kind, id)
                .await
                .err()
                .unwrap()
                .status,
            403
        );
        if kind == Kind::Accept {
            resume::mr_failure(db, writer, target, id).await;
        }
        if kind == Kind::DebitNote {
            preparation::isolated(id, "development");
        }
        let initial = if mr {
            None
        } else {
            Some(preparation::initial(db, writer, &reader, wrong, id, kind).await)
        };
        let (one, two) = tokio::join!(
            sign(db, &writer.headers, target, kind, id),
            sign(db, &writer.headers, target, kind, id)
        );
        let result = one.unwrap_or_else(|err| panic!("sign {ty} {}", err.code));
        assert!(result.bytes == two.unwrap().bytes);
        assert_eq!(result.certificate, certificate);
        assert_eq!(
            result.digest,
            format!("{:x}", Sha256::digest(&result.bytes))
        );
        let xml = std::str::from_utf8(&result.bytes).unwrap();
        let (head, rest) = xml.split_once("<ds:Signature ").unwrap();
        let (_, tail) = rest.split_once("</ds:Signature>").unwrap();
        assert!(format!("{head}{tail}") == original.as_str());
        assert!(xml.contains(&format!("<Clave>{key}</Clave>")) && xml.contains(&seq));
        if mr {
            use base64::{Engine, engine::general_purpose::STANDARD};
            let decision = match kind {
                Kind::Accept => 1,
                Kind::Partial => 2,
                Kind::Reject => 3,
                _ => unreachable!(),
            };
            let original: String = sqlx::query_scalar(
                "SELECT order_body->>'invoiceXmlBase64' FROM receiver_messages WHERE id=$1",
            )
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap();
            assert!(original == fixture(&format!("INVOICE_{decision}")));
            let source = String::from_utf8(STANDARD.decode(original).unwrap()).unwrap();
            let leaf = |s: &str| {
                s.split_once("<ds:X509Certificate>")
                    .unwrap()
                    .1
                    .split_once("</ds:X509Certificate>")
                    .unwrap()
                    .0
                    .to_owned()
            };
            let fingerprint = format!(
                "{:x}",
                Sha256::digest(STANDARD.decode(leaf(&source)).unwrap())
            );
            assert!(
                std::env::var("BILLING_SUPPLIER_CERT_SHA256")
                    .unwrap()
                    .split(',')
                    .any(|fp| fp == fingerprint)
            );
            assert!(leaf(&source) != leaf(xml));
            assert!(xml.contains("<NumeroCedulaEmisor>3101000002</NumeroCedulaEmisor>"));
            assert!(xml.contains("<NumeroCedulaReceptor>3101000001</NumeroCedulaReceptor>"));
            assert!(xml.contains(&format!("<Mensaje>{decision}</Mensaje>")));
            assert!(xml.contains("<TotalFactura>113.00000</TotalFactura>"));
            println!(
                "VA {ty}/{decision} {id} supplier B signed FE SHA256 {:x} buyer A signs MR, original total 113.00000",
                Sha256::digest(source)
            );
        }
        let (stored_cert,raw,sha):(Uuid,String,String)=sqlx::query_as(if mr{
            "SELECT signing_certificate_id,unsigned_xml_storage_key,unsigned_xml_sha256 FROM receiver_artifacts WHERE message_id=$1 AND kind='SIGNED_XML'"
        }else{
            "SELECT signing_certificate_id,unsigned_xml_storage_key,unsigned_xml_sha256 FROM fiscal_xml_artifacts WHERE fiscal_document_id=$1 AND xsd_validation_status='VALID' AND signature_verified_at IS NOT NULL"
        }).bind(id).fetch_one(db).await.unwrap();
        assert_eq!(stored_cert, certificate);
        let bytes = std::fs::read(
            std::path::Path::new(&std::env::var("LOCAL_STORAGE_PATH").unwrap()).join(raw),
        )
        .unwrap();
        assert!(bytes == original.as_str().as_bytes());
        assert_eq!(sha, format!("{:x}", Sha256::digest(&bytes)));
        let index = format!("{root}/{resource}/{id}/artifacts");
        if mr {
            download(db, &reader, &format!("{index}/HACIENDA_RESPONSE_XML"), 404).await;
        } else {
            let api = format!("/api/v1/fiscal-documents/{id}/prepare-xml");
            let replay = expect(request(db, writer, &api, "", &json!({})).await, 201);
            assert_eq!(replay, initial.unwrap());
            assert_eq!(replay["signedXmlSha256"], result.digest);
            assert_eq!(replay["certificateId"], certificate.to_string());
            if kind == Kind::CreditNote {
                preparation::isolated(id, "development");
                preparation::isolated(id, "test");
            }
        }
        let mut dbtx = db.acquire().await.unwrap();
        let response = format!(
            "<MensajeHacienda xmlns=\"https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeHacienda\"><Clave>{key}</Clave><Mensaje>1</Mensaje></MensajeHacienda>\n"
        );
        let bad = response.replace(&key, &"0".repeat(50));
        for (sequence, xml) in [("invalid", &response), (&*seq, &bad)] {
            assert_eq!(
                record_response(&mut dbtx, tenant, target, kind, id, sequence, xml)
                    .await
                    .unwrap_err()
                    .status,
                409
            );
        }
        if matches!(kind, Kind::Invoice | Kind::Accept) {
            resume::response_failure(db, target, kind, id, &seq, &response).await;
        }
        for _ in 0..2 {
            record_response(&mut dbtx, tenant, target, kind, id, &seq, &response)
                .await
                .unwrap();
        }
        let conflict = response.replace(">1<", ">3<");
        assert_eq!(
            record_response(&mut dbtx, tenant, target, kind, id, &seq, &conflict)
                .await
                .unwrap_err()
                .code,
            "FISCAL_RESPONSE_CONFLICT"
        );
        drop(dbtx);
        let entries = if mr {
            let status = expect(
                request(db, &reader, &format!("{resource}/{id}"), "", &Value::Null).await,
                200,
            );
            assert_eq!(
                status["artifacts"],
                json!(["SIGNED_XML", "HACIENDA_RESPONSE_XML"])
            );
            assert_eq!(status["invoiceKey"], key);
            assert_eq!(status["receiverSequence"], seq);
            Value::Null
        } else {
            let entries = expect(request(db, &reader, &index, "", &Value::Null).await, 200);
            assert_eq!(entries.as_array().unwrap().len(), 2);
            assert!(entries[0].get("key").is_none());
            entries
        };
        for (name, bytes) in [
            ("SIGNED_XML", result.bytes),
            ("HACIENDA_RESPONSE_XML", response.into_bytes()),
        ] {
            let route = if mr {
                format!("{index}/{name}")
            } else {
                let item = entries
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|a| a["type"] == name)
                    .unwrap();
                assert_eq!(item["sha256"], format!("{:x}", Sha256::digest(&bytes)));
                assert_eq!(item["sizeBytes"], bytes.len());
                format!("{index}/{}/download", item["id"].as_str().unwrap())
            };
            assert!(download(db, &reader, &route, 200).await == bytes);
            download(db, wrong, &route, 403).await;
            download(db, &blind, &route, 403).await;
            download(db, &reader, &route.replace("SANDBOX", "PRODUCTION"), 403).await;
            download(db, wrong, &route.replace(A, B), 404).await;
            downloads.push((route, bytes));
        }
        println!(
            "06-B/C {ty} {id} JSR105, XSD, content, SHA256 {}, concurrent retry, scoped downloads OK",
            result.digest
        );
    }
    sqlx::query(
        "UPDATE fiscal_signing_certificates SET valid_to=timezone('UTC',now())-interval '1 hour'
        WHERE company_id=$1 AND environment='SANDBOX'",
    )
    .bind(buyer)
    .execute(db)
    .await
    .unwrap();
    let independent = connect(2).await;
    for (route, bytes) in downloads {
        assert!(download(&independent, &reader, &route, 200).await == bytes);
    }
    independent.close().await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM audit_logs WHERE action='fiscal-xml.signed'"
        )
        .await,
        6 + 4
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM audit_logs WHERE action='fiscal-certificate.activation-rejected'"
        )
        .await,
        5
    );
    let logs: String =
        sqlx::query_scalar("SELECT string_agg(to_jsonb(a)::text,'') FROM audit_logs a")
            .fetch_one(db)
            .await
            .unwrap();
    for forbidden in [
        "fiscal-certs/",
        "hacienda-conn/",
        "pkcs12Base64",
        "PRIVATE KEY",
        "<ds:",
        "<Clave>",
    ] {
        assert!(!logs.contains(forbidden));
    }
    for (key, secret) in std::env::vars().filter(|(k, _)| k.starts_with("fiscal-certs/")) {
        assert!(!logs.contains(&key) && !logs.contains(&secret));
    }
    println!(
        "06-A/C rotation + expiry, twelve identical downloads on fresh pool, six signatures plus four resumed FE, audits clean"
    );
}
