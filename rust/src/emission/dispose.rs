//! Terminal, local-only disposition of an explicitly identified, unsent LAB invoice.
use super::*;
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use std::collections::HashMap;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reason {
    reason: String,
}

pub(super) async fn handle(
    State(pool): State<PgPool>,
    Path(path): Path<HashMap<String, String>>,
    headers: HeaderMap,
    Json(request): Json<Reason>,
) -> Response {
    let cid = http::correlation(&headers);
    let result = async {
        let target = http::scoped(&path)?;
        if !delivery::simulation() || !delivery::secure() {
            return Err(missing());
        }
        if !delivery::permitted(target.company) || !matches!(target.environment, Environment::Sandbox) {
            return Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"));
        }
        execute(
            &pool,
            &headers,
            target,
            Operation::DisposeInvoice,
            &json!({"id":path["id"],"reason":request.reason}),
            cid,
        )
        .await
    }
    .await;
    http::response(cid, result, false)
}

fn validate<'a>(headers: &HeaderMap, id: Uuid, reason: &'a str) -> Result<&'a str> {
    require(
        idempotency(headers)? == format!("dispose-{id}"),
        "INVALID_DISPOSITION_KEY",
    )?;
    let reason = reason.trim();
    require(
        (3..=180).contains(&reason.encode_utf16().count()) && !reason.chars().any(char::is_control),
        "INVALID_DISPOSITION_REASON",
    )?;
    Ok(reason)
}

fn refused() -> Denied {
    conflict("FISCAL_DOCUMENT_NOT_DISPOSABLE")
}

// No separate request or queue entry. The row and its single audit event are
// committed atomically by execute(), which checks the current write scope.
pub(super) async fn apply(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    headers: &HeaderMap,
    body: &Value,
) -> Result<Reply> {
    let id = uuid(text(body, "id")?)?;
    let reason = validate(headers, id, text(body, "reason")?)?;
    let actor = format!("api-key:{}", scope.actor);
    let resource = format!("FiscalDocument:{id}");

    // Same row lock as delivery::api::admit. Never put the negative evidence
    // test into this SELECT: a waiter would see a pre-admission snapshot.
    let row = sqlx::query(
        "SELECT status::text,idempotency_key,disposed_at IS NOT NULL AS disposed,
                disposed_by,disposition_reason FROM fiscal_documents
         WHERE id=$1 AND tenant_id=$2 AND company_id=$3 AND environment='SANDBOX'
           AND type='INVOICE' AND superseded_by_fiscal_document_id IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(scope.tenant)
    .bind(scope.company())
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(missing)?;
    let order = row.try_get::<Option<&str>, _>("idempotency_key")?.ok_or_else(refused)?;
    if !delivery::order_allowed(scope.target, "INVOICE", order) {
        return Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"));
    }

    // A job for a sale requires a submission FK, an attempt requires a job FK.
    // Reject every submission, even QUEUED with zero attempts, and independently
    // reject TLS orders, response artifacts and contradictory audit history.
    let clear: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM fiscal_idempotency_keys k
            WHERE k.fiscal_document_id=d.id AND k.tenant_id=d.tenant_id AND k.company_id=d.company_id
              AND k.key=d.idempotency_key AND k.request_hash=d.request_hash
              AND k.operation='fiscal-document.create.invoice' AND k.status='COMPLETED')
         AND NOT EXISTS (SELECT FROM fiscal_submissions s WHERE s.fiscal_document_id=d.id OR s.clave=d.clave)
         AND NOT EXISTS (SELECT FROM fiscal_tls_orders o WHERE o.document_id=d.id OR o.clave=d.clave
              OR (o.company_id=d.company_id AND o.idempotency_key=d.idempotency_key))
         AND NOT EXISTS (SELECT FROM fiscal_artifacts f WHERE f.fiscal_document_id=d.id AND f.type='HACIENDA_RESPONSE_XML')
         AND NOT EXISTS (SELECT FROM audit_logs a WHERE a.resource=d.id::text
              AND a.action IN ('submission.request','submission.reconcile','fiscal-response.stored'))
         AND EXISTS (SELECT FROM fiscal_xml_artifacts x WHERE x.fiscal_document_id=d.id
              AND x.tenant_id=d.tenant_id AND x.company_id=d.company_id AND x.environment=d.environment
              AND x.document_type=d.type AND x.signed_at IS NOT NULL AND x.signature_verified_at IS NOT NULL)
         FROM fiscal_documents d WHERE d.id=$1",
    )
    .bind(id)
    .fetch_one(&mut *db)
    .await?;
    if !clear {
        return Err(refused());
    }
    let doc = signing::Document {
        tenant: scope.tenant,
        id,
        target: scope.target,
        kind: xml::Kind::Invoice,
    };
    let signed = doc.existing(db).await?.ok_or_else(refused)?;
    let (total, matching): (i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER (WHERE api_key_id=$4 AND actor=$5 AND event_class='FISCAL_AUDIT'
              AND metadata->>'signedSha256'=$6)
         FROM audit_logs WHERE tenant_id=$1 AND company_id=$2 AND resource=$3
              AND action='fiscal-document.unsent-disposed'",
    )
    .bind(scope.tenant)
    .bind(scope.company())
    .bind(&resource)
    .bind(scope.actor)
    .bind(&actor)
    .bind(&signed.digest)
    .fetch_one(&mut *db)
    .await?;

    let disposition = (
        row.try_get::<&str, _>("status")?,
        row.try_get::<bool, _>("disposed")?,
        row.try_get::<Option<&str>, _>("disposed_by")?,
        row.try_get::<Option<&str>, _>("disposition_reason")?,
    );
    if first_disposition(disposition, (total, matching), &actor, reason)? {
        let n = sqlx::query(
            "UPDATE fiscal_documents SET status='SUPERSEDED',disposed_at=timezone('UTC',clock_timestamp()),
                disposed_by=$2,disposition_reason=$3,updated_at=timezone('UTC',clock_timestamp())
             WHERE id=$1 AND status='READY_TO_SUBMIT' AND disposed_at IS NULL",
        )
        .bind(id)
        .bind(&actor)
        .bind(reason)
        .execute(&mut *db)
        .await?;
        if n.rows_affected() != 1 {
            return Err(refused());
        }
        sqlx::query(
            "INSERT INTO audit_logs(id,tenant_id,company_id,api_key_id,actor,action,resource,
                event_class,correlation_id,status_code,metadata)
             VALUES(gen_random_uuid(),$1,$2,$3,$4,'fiscal-document.unsent-disposed',$5,
                'FISCAL_AUDIT',$6,200,$7)",
        )
        .bind(scope.tenant)
        .bind(scope.company())
        .bind(scope.actor)
        .bind(&actor)
        .bind(resource)
        .bind(scope.correlation.to_string())
        .bind(json!({"environment":"SANDBOX","status":"SUPERSEDED","signedSha256":signed.digest}))
        .execute(db)
        .await?;
    }
    Ok((StatusCode::OK, json!({"id":id.to_string(),"status":"SUPERSEDED"})))
}

fn first_disposition(
    row: (&str, bool, Option<&str>, Option<&str>),
    audits: (i64, i64),
    actor: &str,
    reason: &str,
) -> Result<bool> {
    match (row, audits) {
        (("READY_TO_SUBMIT", false, None, None), (0, 0)) => Ok(true),
        (("SUPERSEDED", true, Some(by), Some(why)), (1, 1)) if by == actor && why == reason => Ok(false),
        _ => Err(refused()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[test]
    fn scoped_request_binds_exactly_one_key_and_one_reason() {
        assert_eq!(Operation::DisposeInvoice.policy().1, "invoices:write");
        let id = Uuid::new_v4();
        let mut headers = HeaderMap::new();
        assert!(validate(&headers, id, "Ajuste").is_err());
        let key = format!("dispose-{id}");
        headers.insert("idempotency-key", key.parse().unwrap());
        assert_eq!(validate(&headers, id, "  Ajuste  ").unwrap(), "Ajuste");
        assert!(validate(&headers, Uuid::new_v4(), "Ajuste").is_err());
        assert!(validate(&headers, id, &"a".repeat(180)).is_ok());
        for reason in ["   ", " X ", " 01 ", "Bad\r\nValue", &"a".repeat(181)] {
            assert!(validate(&headers, id, reason).is_err());
        }
        headers.append("idempotency-key", key.parse().unwrap());
        assert!(validate(&headers, id, "Ajuste").is_err());
        for raw in [
            r#"{}"#,
            r#"{"reason":"ABC","id":"another"}"#,
            r#"{"reason":"ABC","reason":"DEF"}"#,
            r#"{"reason":42}"#,
        ] {
            assert!(serde_json::from_str::<Reason>(raw).is_err());
        }
    }

    #[test]
    fn ready_once_then_only_identical_replay_with_audit() {
        let ready = ("READY_TO_SUBMIT", false, None, None);
        let disposed = ("SUPERSEDED", true, Some("actor"), Some("motivo"));
        assert!(first_disposition(ready, (0, 0), "actor", "motivo").unwrap());
        assert!(!first_disposition(disposed, (1, 1), "actor", "motivo").unwrap());
        for invalid in [(0, 0), (1, 0), (2, 1), (2, 2)] {
            assert!(first_disposition(disposed, invalid, "actor", "motivo").is_err());
        }
        assert!(first_disposition(ready, (1, 1), "actor", "motivo").is_err());
        assert!(first_disposition(disposed, (1, 1), "otro", "motivo").is_err());
        assert!(first_disposition(disposed, (1, 1), "actor", "otro").is_err());
        for status in ["READY_FOR_XML", "XML_VALIDATED", "ACCEPTED", "REJECTED", "SUPERSEDED"] {
            assert!(first_disposition((status, false, None, None), (0, 0), "actor", "motivo").is_err());
        }
        for bad in [
            ("READY_TO_SUBMIT", true, None, None),
            ("READY_TO_SUBMIT", false, None, Some("motivo")),
            ("READY_TO_SUBMIT", false, Some("actor"), None),
        ] {
            assert!(first_disposition(bad, (0, 0), "actor", "motivo").is_err());
        }
    }

    #[tokio::test]
    async fn router_denies_non_invoice_and_production_without_connecting() {
        let pool = PgPool::connect_lazy("postgresql:///disabled").unwrap();
        let router = http::router(pool);
        let company = Uuid::new_v4();
        let id = Uuid::new_v4();
        for (env, resource) in [
            ("SANDBOX", "tickets"), ("SANDBOX", "credit-notes"),
            ("SANDBOX", "receiver-messages"), ("PRODUCTION", "invoices"),
        ] {
            let uri = format!("/api/v1/companies/{company}/fiscal-documents/{env}/{resource}/{id}/dispose-unsent");
            let req = Request::post(uri).header("content-type","application/json")
                .body(Body::from(r#"{"reason":"Ajuste"}"#)).unwrap();
            let res = router.clone().oneshot(req).await.unwrap();
            assert!(matches!(res.status().as_u16(),403|404));
        }
        let path = format!("/api/v1/companies/{company}/fiscal-documents/SANDBOX/invoices/{id}/dispose-unsent");
        let req = Request::post(path).header("content-type","application/json")
            .body(Body::from(r#"{"reason":"Ajuste","other":false}"#)).unwrap();
        assert_eq!(router.oneshot(req).await.unwrap().status().as_u16(), 422);
    }
}
