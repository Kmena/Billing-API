use super::*;
use crate::access::Decision;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use std::collections::HashMap;

type Params = Path<HashMap<String, String>>;

pub fn router(pool: PgPool) -> Router {
    let resources = Router::new()
        .route("/identity-by-idempotency", get(lookup))
        .route("/identity-by-fiscal-evidence", post(evidence))
        .route("/receiver-messages/{id}", get(status))
        .route("/{resource}", post(create));
    Router::new()
        .route("/api/v1/invoices", post(create))
        .nest(
            "/api/v1/companies/{company}/fiscal-documents/{environment}",
            resources,
        )
        .layer(DefaultBodyLimit::max(3 * 1024 * 1024))
        .with_state(pool)
}

fn response(id: Uuid, result: Result<Reply>, mr: bool) -> Response {
    let correlation = id.to_string();
    let mut response = match result {
        Ok((status, value)) => (status, Json(value)).into_response(),
        Err(err) => {
            let status =
                StatusCode::from_u16(err.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
            if mr {
                (
                    status,
                    Json(json!({"code":err.code,"correlationId":correlation})),
                )
                    .into_response()
            } else if let Some(readiness) = err.readiness {
                (status,Json(json!({"error":{"code":err.code,"correlationId":correlation,"readiness":readiness}}))).into_response()
            } else {
                crate::error(
                    status,
                    &err.code,
                    status.canonical_reason().unwrap_or("Error"),
                    Some(&correlation.parse().unwrap()),
                )
            }
        }
    };
    response
        .headers_mut()
        .insert("x-correlation-id", correlation.parse().unwrap());
    response
}

fn correlation(headers: &HeaderMap) -> Uuid {
    headers
        .get("x-correlation-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| uuid(v).ok())
        .unwrap_or_else(Uuid::new_v4)
}
fn target(company: &str, env: &str) -> Result<Target> {
    Ok(Target {
        company: uuid(company)?,
        environment: match env {
            "SANDBOX" => Environment::Sandbox,
            "PRODUCTION" => Environment::Production,
            _ => return Err(bad("INVALID_ENVIRONMENT")),
        },
    })
}
fn scoped(path: &HashMap<String, String>) -> Result<Target> {
    target(&path["company"], &path["environment"])
}

async fn create(
    State(pool): State<PgPool>,
    Path(path): Params,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Response {
    let resource = path
        .get("resource")
        .map(String::as_str)
        .unwrap_or("invoices");
    let id = correlation(&headers);
    let result = async {
        let destination = if path.is_empty() {
            let destination = target(text(&body, "companyId")?, text(&body, "environment")?)?;
            let m = body.as_object_mut().unwrap();
            m.remove("companyId");
            m.remove("environment");
            // The v1 public controller validates the DTO but forwards no point.
            // Only the company route lets the caller override the default.
            if let Some(point) = m.remove("issuancePoint") {
                point_codes(&point)?;
            }
            destination
        } else {
            scoped(&path)?
        };
        let xml;
        let op = match resource {
            "invoices" => Operation::Invoice,
            "credit-notes" => {
                // The STAG HTTP DTO calls the service's referenceReason "reason".
                if let Some(fields) = body.as_object_mut()
                    && let Some(reason) = fields.remove("reason")
                {
                    require(
                        !fields.contains_key("referenceReason"),
                        "INVALID_FISCAL_FIELDS",
                    )?;
                    fields.insert("referenceReason".into(), reason);
                }
                Operation::CreditNote
            }
            "debit-notes" => Operation::DebitNote,
            "receiver-messages" => {
                let decision = match text(&body, "decision")? {
                    "ACCEPT" => Decision::Accept,
                    "PARTIAL" => Decision::Partial,
                    "REJECT" => Decision::Reject,
                    _ => return Err(bad("INVALID_DECISION")),
                };
                xml = receiver::decode(&body, "invoiceXmlBase64")?;
                Operation::Respond {
                    decision,
                    invoice_xml: &xml,
                }
            }
            _ => return Err(missing()),
        };
        execute(&pool, &headers, destination, op, &body, id).await
    }
    .await;
    response(id, result, resource == "receiver-messages")
}

async fn lookup(
    State(pool): State<PgPool>,
    Path(path): Params,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let id = correlation(&headers);
    let result = async {
        let mut body = json!({});
        for (k, v) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            require(body.get(k.as_ref()).is_none(), "INVALID_IDENTITY_QUERY")?;
            body[k.as_ref()] = json!(v);
        }
        require(body.get("requestHash").is_some(), "INVALID_IDENTITY_QUERY")?;
        execute(
            &pool,
            &headers,
            scoped(&path)?,
            Operation::ReadInvoiceIdentity,
            &body,
            id,
        )
        .await
    }
    .await;
    response(id, result, false)
}

async fn evidence(
    State(pool): State<PgPool>,
    Path(path): Params,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let id = correlation(&headers);
    let result = async {
        require(
            body.get("fiscalPayload").is_some(),
            "INVALID_IDENTITY_QUERY",
        )?;
        execute(
            &pool,
            &headers,
            scoped(&path)?,
            Operation::ReadInvoiceIdentity,
            &body,
            id,
        )
        .await
    }
    .await;
    response(id, result, false)
}
async fn status(State(pool): State<PgPool>, Path(path): Params, headers: HeaderMap) -> Response {
    let id = correlation(&headers);
    let result = async {
        execute(
            &pool,
            &headers,
            scoped(&path)?,
            Operation::ReadReceiverMessage,
            &json!({"operationId":path["id"]}),
            id,
        )
        .await
    }
    .await;
    response(id, result, true)
}
