use super::*;
use chrono::{DateTime, TimeDelta, Utc};
use rand::{Rng, rngs::OsRng};

const INVOICE: &str = "fiscal-document.create.invoice";

fn clave(time: DateTime<Utc>, issuer: &str, number: &str, security: &str) -> String {
    let date = time - TimeDelta::hours(6);
    format!(
        "506{}{:0>12}{number}1{security}",
        date.format("%d%m%y"),
        issuer
    )
}

pub(super) async fn fetch(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    id: Uuid,
    kind: &str,
) -> Result<Value> {
    lab_probe!("document.projection",fetch_optional, sqlx::query_scalar(include_str!("document.sql"))
        .bind(id)
        .bind(scope.tenant)
        .bind(scope.company())
        .bind(scope.env())
        .bind(kind)
        .fetch_optional(db)
        .await)?
        .ok_or_else(|| conflict("FISCAL_IDENTITY_INTEGRITY_ERROR"))
}

async fn existing(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    operation: &str,
    kind: &str,
    key: &str,
    hash: Option<&str>,
    write: bool,
) -> Result<Option<Value>> {
    let Some((status, stored, id, valid, actor)) =
        sqlx::query_as::<_, (String, String, Option<Uuid>, bool, Option<Uuid>)>(
            "SELECT k.status::text,k.request_hash,k.fiscal_document_id,
            coalesce(d.request_hash=k.request_hash AND d.idempotency_key=k.key,false),k.api_key_id
        FROM fiscal_idempotency_keys k LEFT JOIN fiscal_documents d ON d.id=k.fiscal_document_id
        WHERE k.tenant_id=$1 AND k.company_id=$2 AND k.operation=$3 AND k.key=$4 FOR SHARE OF k",
        )
        .bind(scope.tenant)
        .bind(scope.company())
        .bind(operation)
        .bind(key)
        .fetch_optional(&mut *db)
        .await?
    else {
        return Ok(None);
    };
    if write && delivery::secure() && actor!=Some(scope.actor) { return Err(Denied::new(403,"FISCAL_ISSUANCE_BLOCKED")); }
    if hash.is_some_and(|h| !h.eq_ignore_ascii_case(&stored)) {
        return Err(if write {
            conflict("IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST")
        } else {
            missing()
        });
    }
    if status != "COMPLETED" && write {
        return Err(conflict("IDEMPOTENCY_REQUEST_IN_PROGRESS"));
    }
    let id = id
        .filter(|_| valid && status == "COMPLETED")
        .ok_or_else(|| conflict("FISCAL_IDENTITY_INTEGRITY_ERROR"))?;
    if write { delivery::permit::document(db,id,scope.actor,false).await?; }
    fetch(db, scope, id, kind).await.map(Some)
}

pub async fn recover(db: &mut PgConnection, scope: &Scope<'_>, body: &Value) -> Result<Value> {
    let key = text(body, "idempotencyKey")?;
    let (operation, kind) = if matches!(scope.op,Operation::ReadTicketIdentity) {
        require(delivery::secure() && delivery::permitted(scope.company())
            && matches!(scope.target.environment, Environment::Sandbox), "INVALID_IDENTITY_QUERY")?;
        ("fiscal-document.create.ticket","TICKET")
    } else { (INVOICE,"INVOICE") };
    require(
        key.len() <= 255 && text(body, "operation")? == operation,
        "INVALID_IDENTITY_QUERY",
    )?;
    let hash = if body.get("requestHash").is_some() {
        payload::only(body, &["requestHash", "operation", "idempotencyKey"])?;
        let hash = text(body, "requestHash")?;
        require(
            hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
            "INVALID_IDENTITY_QUERY",
        )?;
        Some(hash)
    } else {
        payload::only(
            body,
            &[
                "fiscalPayload",
                "equivalenceContractVersion",
                "operation",
                "idempotencyKey",
            ],
        )?;
        require(
            body["equivalenceContractVersion"] == payload::VERSION,
            "FISCAL_PAYLOAD_CONTRACT_VERSION_UNSUPPORTED",
        )?;
        payload::fields(&body["fiscalPayload"])?;
        None
    };
    let doc = existing(db, scope, operation, kind, key, hash, false)
        .await?
        .ok_or_else(missing)?;
    let mut result = json!({"fiscalDocumentId":doc["id"],"companyId":doc["companyId"],"environment":doc["environment"],
        "documentType":doc["type"],"status":doc["status"],"clave":doc["clave"],"consecutive":doc["consecutive"],
        "idempotencyKey":key,"operation":operation,"reservationStatus":"COMPLETED"});
    if hash.is_some() {
        result["requestHashVerified"] = json!(true);
    } else {
        let input = payload::evidence(&body["fiscalPayload"])
            .map_err(|_| bad("FISCAL_PAYLOAD_EVIDENCE_INVALID"))?;
        let mut stored = doc;
        stored["receiver"] = stored["receiverSnapshot"].take();
        if payload::evidence(&stored)
            .map_err(|_| conflict("FISCAL_IDENTITY_EVIDENCE_INTEGRITY_ERROR"))?
            != input
        {
            return Err(missing());
        }
        result["fiscalPayloadEquivalent"] = json!(true);
        result["equivalenceContractVersion"] = json!(payload::VERSION);
    }
    Ok(result)
}

async fn note_source(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    order: &Value,
) -> Result<(Uuid, Value)> {
    payload::only(
        order,
        &[
            "sourceDocumentId",
            "adjustment",
            "referenceCode",
            "referenceCodeOther",
            "referenceReason",
            "lines",
        ],
    )?;
    let id = uuid(text(order, "sourceDocumentId")?)?;
    let detail = order.get("referenceCodeOther");
    require(
        (detail.is_none() || order.get("adjustment").is_some())
            && adjustment::reference(
                text(order, "referenceCode")?,
                detail,
                text(order, "referenceReason")?,
            ),
        "CORRECTION_REFERENCE_INVALID",
    )?;
    let source=sqlx::query_scalar::<_,String>("SELECT type::text FROM fiscal_documents WHERE id=$1 AND tenant_id=$2 AND company_id=$3
        AND environment::text=$4 AND type IN ('INVOICE','TICKET') AND status='ACCEPTED' AND disposed_at IS NULL FOR UPDATE")
        .bind(id).bind(scope.tenant).bind(scope.company()).bind(scope.env()).fetch_optional(&mut *db).await?;
    if source.as_deref()==Some("TICKET") {
        return Err(conflict("TICKET_CORRECTION_PENDING_POLICY"));
    }
    if source.is_none() {
        return Err(Denied::new(404, "CORRECTION_SOURCE_NOT_FOUND"));
    }
    if matches!(scope.op, Operation::CreditNote) && order.get("adjustment").is_none() {
        require(
            order.get("lines").is_none(),
            "CREDIT_NOTE_LINES_NOT_ALLOWED",
        )?;
    }
    Ok((id, fetch(db, scope, id, "INVOICE").await?))
}

async fn note(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    order: &Value,
    issuer: &Value,
    (id, doc): (Uuid, Value),
) -> Result<(Value, Uuid, Value)> {
    if doc["issuerSnapshot"]["identificationNumber"] != issuer["identificationNumber"] {
        return Err(conflict("CORRECTION_ISSUER_CHANGED"));
    }
    if sqlx::query("SELECT id FROM fiscal_xml_artifacts WHERE fiscal_document_id=$1 AND tenant_id=$2 AND company_id=$3
        AND environment::text=$4 AND document_type='INVOICE' AND xsd_validation_status='VALID'
        AND signed_xml_storage_key IS NOT NULL AND signature_verified_at IS NOT NULL FOR SHARE")
        .bind(id).bind(scope.tenant).bind(scope.company()).bind(scope.env()).fetch_optional(&mut *db).await?.is_none(){
        return Err(conflict("CORRECTION_SOURCE_XML_UNVERIFIED"));
    }
    let explicit = order.get("adjustment").is_some();
    if explicit {
        adjustment::source(db, scope, id, &doc).await?;
        adjustment::lines(scope.op, order, &doc, true)?;
    }
    if matches!(scope.op, Operation::CreditNote) && order["adjustment"] != "PARTIAL" {
        // Keep the historical guard on issuing a full credit twice.
        if sqlx::query("SELECT id FROM fiscal_documents WHERE source_fiscal_document_id=$1 AND type='CREDIT_NOTE'")
            .bind(id).fetch_optional(&mut *db).await?.is_some(){return Err(conflict("CREDIT_NOTE_ALREADY_EXISTS"));}
    }
    let lines = if matches!(scope.op, Operation::CreditNote) && !explicit {
        &doc["lines"]
    } else {
        &order["lines"]
    };
    if matches!(scope.op, Operation::CreditNote) {
        let requested = payload::calculate(lines, false, false)?.total();
        credit_limit::check(db, scope.tenant, scope.target, &doc, requested).await?;
    }
    let body = json!({"receiver":doc["receiverSnapshot"],"currency":doc["currency"],"exchangeRate":doc["exchangeRate"],
        "saleCondition":doc["saleCondition"],"paymentMethod":doc["paymentMethod"],"creditTermDays":doc["creditTermDays"],
        "issuancePoint":{"branchCode":doc["branchCode"],"terminalCode":doc["terminalCode"]},"lines":lines});
    let mut reference = json!({"documentTypeCode":"01","clave":doc["clave"],"issueDate":doc["issueDate"],
        "code":order["referenceCode"],"reason":order["referenceReason"]});
    if explicit {
        reference["adjustment"] = order["adjustment"].clone();
        // Preserve issueDate (UTC) for age/identity checks. Existing snapshots
        // without this marker retain their exact previously signed bytes.
        if delivery::secure() {
            reference["sourceXmlDate"]=json!(xml::local_date(text(&doc,"issueDate")?)?);
        }
        if let Some(detail) = order.get("referenceCodeOther") {
            reference["codeOther"] = detail.clone();
        }
    }
    Ok((body, id, reference))
}

pub async fn create(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    headers: &HeaderMap,
    order: &Value,
) -> Result<Reply> {
    create_order(db,scope,headers,order,#[cfg(feature="lab-multi")] None).await
}

pub(super) async fn create_order(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    headers: &HeaderMap,
    order: &Value,
    #[cfg(feature="lab-multi")] origin: Option<&access::invoice_lab::Resolution>,
) -> Result<Reply> {
lab_span!("create.order");
    let key = idempotency(headers)?;
    let ticket = matches!(scope.op, Operation::Ticket);
    let invoice = matches!(scope.op, Operation::Invoice | Operation::Ticket);
    if ticket {
        if !delivery::order_allowed(scope.target, "TICKET", key) {
            return Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"));
        }
        payload::ticket_shape(order)?;
    }
    if invoice {
        payload::fields(order)?;
        let version = header(headers, "x-fiscal-payload-contract-version")?;
        let proof = header(headers, "x-fiscal-payload-hash")?;
        if ticket && (version.is_some() || proof.is_some()) { return Err(bad("INVALID_FISCAL_FIELDS")); }
        if version.is_some() || proof.is_some() {
            require(
                version.is_some() && proof.is_some(),
                "FISCAL_PAYLOAD_EQUIVALENCE_HEADERS_REQUIRED",
            )?;
            require(
                version == Some(payload::VERSION),
                "FISCAL_PAYLOAD_CONTRACT_VERSION_UNSUPPORTED",
            )?;
            let expected = payload::evidence(order)?;
            require(
                proof.is_some_and(|h| h.eq_ignore_ascii_case(&expected)),
                "FISCAL_PAYLOAD_HASH_INVALID",
            )?;
        }
    }
    let explicit = !invoice && order.get("adjustment").is_some();
    if !invoice && crate::runtime::writing_api() {
        require(explicit, "ADJUSTMENT_REQUIRED")?;
    }
    if explicit {
        adjustment::enabled(scope.target)?;
    }
    let (hash, credit_source) = if matches!(scope.op, Operation::CreditNote) && !explicit {
        let source = note_source(db, scope, order).await?;
        (
            payload::credit_request(scope, order, &source.1),
            Some(source),
        )
    } else {
        (payload::request(scope, order), None)
    };
    let operation = scope.operation();
    #[cfg(feature="lab-multi")]
    let prior = match origin {
        Some(grant) => invoice_scope::existing(db,scope,grant,key,&hash).await?,
        None => existing(db, scope, &operation, scope.kind(), key, Some(&hash), true).await?,
    };
    #[cfg(not(feature="lab-multi"))]
    let prior = existing(db, scope, &operation, scope.kind(), key, Some(&hash), true).await?;
    if let Some(mut doc) = prior
    {
        if ticket { doc["requestHash"]=json!(hash); }
        return Ok((StatusCode::CREATED, doc));
    }
    if ticket && order.get("issuancePoint").is_some() {
        return Err(bad("SANDBOX_ISSUANCE_POINT_INVALID"));
    }
    let issuer: Value = lab_probe!("create.issuer",fetch_optional, sqlx::query_scalar(include_str!("issuer.sql"))
        .bind(scope.company())
        .bind(scope.tenant)
        .fetch_optional(&mut *db)
        .await)?
        .ok_or_else(|| Denied::new(422, "FISCAL_ISSUANCE_BLOCKED"))?;
    let (body, source, reference) = if invoice {
        (order.clone(), None, None)
    } else {
        let original = match credit_source {
            Some(original) => original,
            None => note_source(db, scope, order).await?,
        };
        let (body, id, reference) = note(db, scope, order, &issuer, original).await?;
        (body, Some(id), Some(reference))
    };
    let totals = if ticket { payload::ticket_totals(&body)? } else { payload::totals(&body, invoice)? };
    if !cfg!(feature="lab") {
        let variant = if ticket {
            if body["receiver"].is_null() { "ANONYMOUS" } else { "IDENTIFIED" }
        } else if invoice { "FE" } else { text(order, "adjustment")? };
        delivery::permit::create(scope,variant,key,&hash,text(&totals,"totalAmount")?)?;
    }
    let now = reference_age::now(scope.target)?;
    if let Some(reference) = &reference {
        reference_age::check(text(reference, "issueDate")?, now)?;
    }
    #[cfg(feature="lab-multi")]
    let number = match origin {
        Some(grant) => {
            let readiness = access::invoice_lab::issuer::check(grant).await;
            let number = scope.allocate_with(db,&body["issuancePoint"],&readiness).await?;
            if number.point != grant.point {
                return Err(Denied::new(403,"FISCAL_ISSUANCE_BLOCKED"));
            }
            number
        }
        None => scope.allocate(db,&body["issuancePoint"]).await?,
    };
    #[cfg(not(feature="lab-multi"))]
    let number = scope.allocate(db, &body["issuancePoint"]).await?;
    let security = format!("{:08}", OsRng.gen_range(0..100_000_000));
    let fiscal_key = clave(
        now,
        text(&issuer, "identificationNumber")?,
        &number.consecutive,
        &security,
    );
    let id = Uuid::new_v4();
    #[cfg(feature="lab-multi")]
    crate::activation::identify(id,scope.company(),None);
    lab_probe!("create.document",execute, sqlx::query(r#"INSERT INTO fiscal_documents(id,tenant_id,company_id,environment,type,issuance_point_id,
        branch_code,terminal_code,sequence_value,consecutive,clave,security_code,issue_date,issuer_snapshot,
        receiver_snapshot,currency,exchange_rate,sale_condition,credit_term_days,payment_method,lines,totals,
        idempotency_key,request_hash,source_fiscal_document_id,reference_snapshot,updated_at)
        VALUES($1,$2,$3,$4::text::"HaciendaEnvironment",$5::text::"FiscalDocumentType",$6,$7,$8,$9,$10,$11,$12,
        $13::text::timestamptz AT TIME ZONE 'UTC',$14,$15::jsonb->'receiver',$15->>'currency',($15->>'exchangeRate')::numeric,
        $15->>'saleCondition',($15->>'creditTermDays')::int,$15->>'paymentMethod',$15->'lines',$16,$17,$18,$19,$20,timezone('UTC',now()))"#)
        .bind(id).bind(scope.tenant).bind(scope.company()).bind(scope.env()).bind(scope.kind()).bind(number.point)
        .bind(number.branch).bind(number.terminal).bind(number.value).bind(&number.consecutive).bind(&fiscal_key).bind(security)
        .bind(now.to_rfc3339_opts(chrono::SecondsFormat::Millis,true)).bind(&issuer).bind(&body).bind(&totals)
        .bind(key).bind(&hash).bind(source).bind(&reference).execute(&mut *db).await)?;
    #[cfg(feature="lab-multi")]
    if let Some(grant)=origin {
        invoice_scope::record(db,grant,id,key,&hash).await?;
    }
    #[cfg(not(feature="lab-multi"))]
    let legacy = true;
    #[cfg(feature="lab-multi")]
    let legacy = origin.is_none();
    if legacy {
        sqlx::query("INSERT INTO fiscal_idempotency_keys(id,tenant_id,company_id,key,api_key_id,operation,request_hash,status,fiscal_document_id,updated_at)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,'COMPLETED',$7,timezone('UTC',now()))")
        .bind(scope.tenant).bind(scope.company()).bind(key).bind(scope.actor).bind(operation).bind(&hash).bind(id).execute(&mut *db).await?;
    }
    if !cfg!(feature="lab") {
        delivery::permit::bind(db,scope,id,order,json!({
            "issuer":issuer,"body":body,"totals":totals,"source":source.map(|v|v.to_string()),"reference":reference,
            "clave":fiscal_key,"number":number.consecutive,"point":number.point.to_string(),
            "date":now.to_rfc3339_opts(chrono::SecondsFormat::Millis,true)
        })).await?;
    }
    if let Some(source) = source {
        sqlx::query("INSERT INTO fiscal_note_audit(id,tenant_id,company_id,fiscal_document_id,source_document_id,api_key_id,action,request_hash)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7)")
            .bind(scope.tenant).bind(scope.company()).bind(id).bind(source).bind(scope.actor).bind(format!("{}.{}",scope.kind(),if delivery::simulation(){"CREATED_LAB"}else{"CREATED_SANDBOX"})).bind(&hash).execute(&mut *db).await?;
    }
    let mut created = fetch(db, scope, id, scope.kind()).await?;
    if ticket {
        created["requestHash"]=json!(hash);
        let kind=xml::Kind::Ticket;
        xml::validation::validate(kind, &xml::sale(&created, kind)?).await?;
    }
    if explicit {
        // Reject invalid XML before committing the number or its reservation.
        let kind = adjustment::kind(scope.op)?;
        xml::validation::validate(kind, &xml::sale(&created, kind)?).await?;
    }
    scope.audit(db, id).await?;
    Ok((StatusCode::CREATED, created))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn costa_rica_midnight() {
        for (iso, date) in [
            ("2026-01-01T05:59:59.999Z", "311225"),
            ("2026-01-01T06:00:00Z", "010126"),
        ] {
            assert_eq!(
                clave(
                    iso.parse().unwrap(),
                    "3101000001",
                    "04500321010000000001",
                    "09000000"
                ),
                format!("506{date}00310100000104500321010000000001109000000")
            );
        }
    }
}
