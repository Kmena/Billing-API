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
        .route("/{resource}/{id}/submit", post(delivery::submission))
        .route("/{resource}/{id}/submission", get(delivery::submission))
        .route(
            "/{resource}/{id}/submission/reconcile",
            post(delivery::submission),
        )
        .route("/identity-by-idempotency", get(lookup))
        .route("/identity-by-fiscal-evidence", post(evidence))
        .route("/receiver-messages/{id}", get(status))
        .route("/{resource}/{id}", get(read_sale))
        .route("/{resource}/{id}/artifacts", get(artifacts))
        .route(
            "/{resource}/{id}/artifacts/{artifact}/download",
            get(artifacts),
        )
        .route("/receiver-messages/{id}/artifacts/{kind}", get(artifacts))
        .route("/{resource}", post(create));
    #[cfg(feature = "lab")]
    let resources = resources.route("/invoices/{id}/dispose-unsent", post(dispose::handle));
    let app = Router::new();
    let app = app.route("/api/v1/tickets", post(create));
    app
        .route("/api/v1/hacienda/callback", post(delivery::callback))
        .route("/api/v1/invoices", post(create))
        .route(
            "/api/v1/fiscal-documents/{id}/prepare-xml",
            post(prepare_xml),
        )
        .nest(
            "/api/v1/companies/{company}/fiscal-documents/{environment}",
            resources,
        )
        .layer(DefaultBodyLimit::max(3 * 1024 * 1024))
        .with_state(pool)
}

pub(super) fn response(id: Uuid, result: Result<Reply>, mr: bool) -> Response {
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

pub(super) fn correlation(headers: &HeaderMap) -> Uuid {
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
pub(super) fn scoped(path: &HashMap<String, String>) -> Result<Target> {
    target(&path["company"], &path["environment"])
}

async fn create(
    State(pool): State<PgPool>,
    Path(path): Params,
    uri: axum::http::Uri,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Response {
    let resource = path
        .get("resource")
        .map(String::as_str)
        .unwrap_or(if uri.path() == "/api/v1/tickets" { "tickets" } else { "invoices" });
    let id = correlation(&headers);
    let result = async {
        let destination = if path.is_empty() {
            let destination = target(text(&body, "companyId")?, text(&body, "environment")?)?;
            let m = body.as_object_mut().unwrap();
            m.remove("companyId");
            m.remove("environment");
            // Only the historical FE alias drops a validated point. TE must
            // compare the unmodified command before rejecting new overrides.
            if resource == "invoices" && let Some(point) = m.remove("issuancePoint") {
                point_codes(&point)?;
            }
            destination
        } else {
            scoped(&path)?
        };
        let kind=match resource {
            "receiver-messages"=>"RECEIVER_MESSAGE", "invoices"=>"INVOICE", "tickets"=>"TICKET", "credit-notes"=>"CREDIT_NOTE","debit-notes"=>"DEBIT_NOTE",
            _=>"",
        };
        if resource != "tickets" && delivery::secure() {
            let order = header(&headers,"idempotency-key")?.ok_or_else(missing)?;
            if !path.is_empty() && delivery::cash_preparation(destination, kind, order) {
                point_codes(&body["issuancePoint"])?;
                require(body["currency"] == "CRC" && body["saleCondition"] == "01" &&
                    matches!(body["paymentMethod"].as_str(),Some("01"|"02"|"04")), "INVALID_CASH_INVOICE")?;
            } else if !delivery::order_allowed(destination,kind,order) {
                #[cfg(all(feature="lab",feature="lab-multi"))]
                if access::invoice_lab::candidate(destination,!path.is_empty(),resource,order) {
                    let point = body.get("issuancePoint").map(point_codes).transpose()?;
                    return invoice_scope::handle(&pool,&headers,destination,&body,point.as_deref(),id).await;
                }
                return Err(Denied::new(403,"FISCAL_ISSUANCE_BLOCKED"));
            }
        }
        let xml;
        let op = match resource {
            "invoices" => Operation::Invoice,
            "tickets" if delivery::secure() => Operation::Ticket,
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
        if matches!(op, Operation::CreditNote | Operation::DebitNote)
            && body.get("adjustment").is_some()
        {
            body["sourceDocumentId"] = json!(uuid(text(&body, "sourceDocumentId")?)?.to_string());
        }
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
            if body["operation"]=="fiscal-document.create.ticket" && delivery::secure() {
                Operation::ReadTicketIdentity
            } else { Operation::ReadInvoiceIdentity },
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
            if body["operation"]=="fiscal-document.create.ticket" && delivery::secure() {
                Operation::ReadTicketIdentity
            } else { Operation::ReadInvoiceIdentity },
            &body,
            id,
        )
        .await
    }
    .await;
    response(id, result, false)
}
async fn read_sale(State(pool): State<PgPool>, Path(path): Params, headers: HeaderMap) -> Response {
    let id=correlation(&headers);
    let result=async {
        let target=scoped(&path)?;
        #[cfg(all(feature="lab",feature="lab-multi"))]
        if access::invoice_lab::enabled() && path["resource"]=="invoices" && !delivery::permitted(target.company) {
            let doc=uuid(&path["id"])?;
            let (mut tx,owner)=invoice_scope::Owner::open(
                &pool,&headers,target,doc,invoice_scope::Purpose::Read,&mut Event::new()).await?;
            let scope=Scope{tenant:owner.grant.tenant,actor:owner.grant.actor,target,
                op:Operation::ReadInvoiceIdentity,correlation:id};
            let body=document::fetch(&mut tx,&scope,doc,"INVOICE").await?;
            owner.check(&mut tx).await?;
            tx.commit().await?;
            return Ok((StatusCode::OK,body));
        }
        if !delivery::secure() || !delivery::permitted(target.company) || !matches!(target.environment,Environment::Sandbox) {
            return Err(missing())
        }
        let op=match path["resource"].as_str(){
            "tickets"=>Operation::ReadTicket,
            "credit-notes"=>Operation::ReadCreditArtifact,
            "debit-notes"=>Operation::ReadDebitArtifact,
            _=>return Err(missing())
        };
        execute(&pool,&headers,target,op,&json!({"id":path["id"]}),id).await
    }.await;
    response(id,result,false)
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

async fn prepare_xml(
    State(pool): State<PgPool>,
    Path(path): Params,
    headers: HeaderMap,
) -> Response {
    let result=async{
        let id=uuid(&path["id"])?;
        #[cfg(all(feature="lab",feature="lab-multi"))]
        let proof=match auth::preparation(&headers,&pool).await.map_err(|e|Denied::new(e.status().as_u16(),e.code))? {
            auth::Preparation::Legacy(request)=>request,
            auth::Preparation::Invoice(applicant)=>{
                let signed=signing::prepare_invoice(&pool,applicant,id).await?;
                return prepared(&pool,id,signed).await;
            }
        };
        #[cfg(not(all(feature="lab",feature="lab-multi")))]
        let proof=auth::authenticate_request(&headers,&pool).await.map_err(|e|Denied::new(e.status().as_u16(),e.code))?;
        let (company,environment,ty):(Uuid,String,String)=sqlx::query_as("SELECT d.company_id,d.environment::text,d.type::text
            FROM fiscal_documents d JOIN api_keys k ON k.tenant_id=d.tenant_id JOIN api_key_companies a
            ON a.api_key_id=k.id AND a.company_id=d.company_id WHERE d.id=$1 AND k.id=$2")
            .bind(id).bind(proof.key.id).fetch_optional(&pool).await?.ok_or_else(missing)?;
        if delivery::secure(){
            let order:String=sqlx::query_scalar("SELECT idempotency_key FROM fiscal_documents WHERE id=$1")
                .bind(id).fetch_one(&pool).await?;
            let destination = target(&company.to_string(),&environment)?;
            if !delivery::order_allowed(destination,&ty,&order) &&
                !delivery::cash_preparation(destination,&ty,&order) {
                return Err(Denied::new(403,"FISCAL_ISSUANCE_BLOCKED"))
            }
        }
        let kind=match ty.as_str(){
            "INVOICE"=>xml::Kind::Invoice,"TICKET" if delivery::secure()=>xml::Kind::Ticket,"CREDIT_NOTE"=>xml::Kind::CreditNote,
            "DEBIT_NOTE"=>xml::Kind::DebitNote,_=>return Err(missing())
        };
        let signed=signing::sign_request(&pool,proof,target(&company.to_string(),&environment)?,kind,id).await?;
        prepared(&pool,id,signed).await
    }.await;
    response(correlation(&headers), result, false)
}

async fn prepared(pool:&PgPool,id:Uuid,signed:signing::Signed)->Result<Reply> {
        let value=lab_probe!("pool.prepared",fetch_one, sqlx::query_scalar(r#"SELECT jsonb_build_object('fiscalDocumentId',d.id,'status',d.status,
            'artifactId',x.id,'schemaVersion',x.schema_version,'unsignedXmlSha256',x.unsigned_xml_sha256,
            'signedXmlSha256',x.signed_xml_sha256,'signedAt',to_char(x.signed_at,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            'signatureVerifiedAt',to_char(x.signature_verified_at,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            'certificateId',x.signing_certificate_id) FROM fiscal_xml_artifacts x
            JOIN fiscal_documents d ON d.id=x.fiscal_document_id AND d.tenant_id=x.tenant_id
            AND d.company_id=x.company_id AND d.environment=x.environment AND d.type=x.document_type
            WHERE d.id=$1 AND x.signed_xml_sha256=$2 AND x.signing_certificate_id=$3
            AND x.schema_version='v4.4' AND x.xml_profile_version='serializer-v1'"#)
            .bind(id).bind(signed.digest).bind(signed.certificate).fetch_one(pool).await)?;
        Ok((StatusCode::CREATED,value))
}

async fn artifacts(State(pool): State<PgPool>, Path(path): Params, headers: HeaderMap) -> Response {
    let correlation = correlation(&headers);
    let mr = path.contains_key("kind");
    let result = async {
        let resource = path
            .get("resource")
            .map(String::as_str)
            .unwrap_or("receiver-messages");
        if !mr && resource == "receiver-messages" {
            return Err(missing());
        }
        signing::read(
            &pool,
            &headers,
            scoped(&path)?,
            resource,
            uuid(&path["id"])?,
            path.get("kind")
                .or_else(|| path.get("artifact"))
                .map(String::as_str),
        )
        .await
    }
    .await;
    let mut reply = match result {
        Ok(signing::Output::Download(name, bytes)) => (
            [
                ("content-type", "application/xml".to_string()),
                (
                    "content-disposition",
                    format!("attachment; filename=\"{name}\""),
                ),
                ("x-correlation-id", correlation.to_string()),
            ],
            bytes,
        )
            .into_response(),
        Ok(signing::Output::Index(items)) => response(
            correlation,
            Ok((StatusCode::OK, Value::Array(items))),
            false,
        ),
        Err(error) => response(correlation, Err(error), mr),
    };
    reply
        .headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    reply
}
