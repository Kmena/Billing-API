use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

pub fn decode(body: &Value, name: &str) -> Result<String> {
    let bytes = STANDARD
        .decode(text(body, name)?)
        .map_err(|_| bad("INVALID_BASE64"))?;
    if bytes.len() > 1_048_576 {
        return Err(Denied::new(413, "XML_TOO_LARGE"));
    }
    let xml = String::from_utf8(bytes).map_err(|_| bad("INVALID_UTF8"))?;
    Ok(xml)
}

pub async fn status(db: &mut PgConnection, scope: &Scope<'_>, id: Uuid) -> Result<Value> {
    sqlx::query_scalar("SELECT jsonb_strip_nulls(jsonb_build_object('operationId',id,'invoiceKey',invoice_key,
        'receiverSequence',receiver_sequence,'decision',decision,'reason',reason,'deliveryStatus',delivery_status,
        'haciendaStatus',hacienda_status,'artifacts',coalesce((SELECT jsonb_agg(a.kind ORDER BY a.created_at,a.kind DESC)
        FROM receiver_artifacts a WHERE a.message_id=m.id AND a.company_id=m.company_id
        AND a.tenant_id=m.tenant_id AND a.environment=m.environment),'[]'::jsonb))) FROM receiver_messages m
        WHERE id=$1 AND tenant_id=$2 AND company_id=$3 AND environment::text=$4")
        .bind(id).bind(scope.tenant).bind(scope.company()).bind(scope.env()).fetch_optional(db).await?.ok_or_else(missing)
}

async fn remember(db: &mut PgConnection, scope: &Scope<'_>, key: Uuid, id: Uuid) -> Result<()> {
    sqlx::query(
        r#"INSERT INTO receiver_message_keys(tenant_id,company_id,environment,key,operation_id)
        VALUES($1,$2,$3::text::"HaciendaEnvironment",$4,$5)"#,
    )
    .bind(scope.tenant)
    .bind(scope.company())
    .bind(scope.env())
    .bind(key)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) fn check_fields(body: &Value) -> Result<()> {
    if body.get("reason").is_some() || body["decision"] != "ACCEPT" {
        let reason = body["reason"].as_str().unwrap_or("");
        if !(5..=160).contains(&reason.trim().chars().count()) || reason.chars().count() > 160 {
            return Err(Denied::new(422, "INVALID_REASON"));
        }
    }
    if let Some(condition) = body.get("taxCondition") {
        require(
            matches!(condition.as_str(), Some("01" | "02" | "03" | "04" | "05")),
            "INVALID_MR_FIELD",
        )?;
    }
    if body.get("activityCode").is_some() {
        require(
            body["taxCondition"] != "05" && digits(text(body, "activityCode")?, 6),
            "INVALID_MR_FIELD",
        )?;
    }
    Ok(())
}

pub(super) fn check_amounts(body: &Value, tax: i128, total: i128) -> Result<()> {
    for (name, max) in [("taxToCredit", tax), ("applicableExpense", total)] {
        if let Some(value) = body.get(name) {
            require(payload::units(value)? <= max, "INVALID_MR_AMOUNT")?;
        }
    }
    Ok(())
}

pub async fn create(
    db: &mut PgConnection,
    scope: &Scope<'_>,
    headers: &HeaderMap,
    body: &Value,
) -> Result<Reply> {
    let Operation::Respond { invoice_xml, .. } = scope.op else {
        unreachable!()
    };
    let key = uuid(idempotency(headers)?)?;
    let mut command = body.clone();
    command.sort_all_objects();
    let hash = payload::digest(&command);
    if let Some((id,stored))=sqlx::query_as::<_,(Uuid,String)>("SELECT m.id,m.request_hash FROM receiver_message_keys k
        JOIN receiver_messages m ON k.operation_id=m.id WHERE k.tenant_id=$1 AND k.company_id=$2 AND k.environment::text=$3 AND k.key=$4")
        .bind(scope.tenant).bind(scope.company()).bind(scope.env()).bind(key).fetch_optional(&mut *db).await?{
        if stored!=hash{return Err(conflict("IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"));}
        return Ok((StatusCode::OK,status(db,scope,id).await?));
    }
    payload::only(
        body,
        &[
            "invoiceXmlBase64",
            "invoiceAcceptanceXmlBase64",
            "authorizationId",
            "decision",
            "reason",
            "activityCode",
            "taxCondition",
            "taxToCredit",
            "applicableExpense",
            "previousOperationId",
        ],
    )?;
    let auth = text(body, "authorizationId")?;
    let decision = text(body, "decision")?;
    check_fields(body)?;
    if body.get("previousOperationId").is_some() {
        return Err(conflict("RECEIVER_CORRECTION_BLOCKED"));
    }
    let acceptance = decode(body, "invoiceAcceptanceXmlBase64")?;
    if !access::invoice_xml_allowed(invoice_xml) || !access::invoice_xml_allowed(&acceptance) {
        return Err(Denied::new(422, "INVALID_INVOICE_EVIDENCE"));
    }
    let row = sqlx::query(include_str!("receiver.sql"))
        .bind(invoice_xml)
        .bind(acceptance)
        .bind(scope.company())
        .bind(scope.tenant)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| Denied::new(422, "INVALID_INVOICE_EVIDENCE"))?;
    let invoice: &str = row.try_get("invoice_key")?;
    check_amounts(
        body,
        payload::units(&json!(row.try_get::<&str, _>("tax")?))?,
        payload::units(&json!(row.try_get::<&str, _>("total")?))?,
    )?;
    if let Some((id,stored))=sqlx::query_as::<_,(Uuid,String)>("SELECT id,request_hash FROM receiver_messages
        WHERE tenant_id=$1 AND company_id=$2 AND environment::text=$3 AND invoice_key=$4 FOR UPDATE")
        .bind(scope.tenant).bind(scope.company()).bind(scope.env()).bind(invoice).fetch_optional(&mut *db).await?{
        if stored!=hash{return Err(conflict("RECEIVER_DECISION_CONFLICT"));}
        remember(db,scope,key,id).await?;
        return Ok((StatusCode::OK,status(db,scope,id).await?));
    }
    let number = scope.allocate(db, &Value::Null).await?;
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO receiver_messages(id,tenant_id,company_id,environment,api_key_id,issuance_point_id,
        invoice_key,receiver_sequence,decision,authorization_id,reason,order_body,total,tax,request_hash)
        VALUES($1,$2,$3,$4::text::"HaciendaEnvironment",$5,$6,$7,$8,$9,$10,$11,$12,$13::text::numeric,$14::text::numeric,$15)"#)
        .bind(id).bind(scope.tenant).bind(scope.company()).bind(scope.env()).bind(scope.actor).bind(number.point)
        .bind(invoice).bind(number.consecutive).bind(decision).bind(auth).bind(body["reason"].as_str()).bind(body)
        .bind(row.try_get::<&str,_>("total")?).bind(row.try_get::<&str,_>("tax")?).bind(hash).execute(&mut *db).await?;
    remember(db, scope, key, id).await?;
    sqlx::query("INSERT INTO fiscal_jobs(id,receiver_message_id,phase,correlation_id,actor_id,policy) VALUES(gen_random_uuid(),$1,'PREPARE_MR',$2,$3,$4)")
        .bind(id).bind(scope.correlation).bind(scope.actor).bind(delivery::policy()?).execute(&mut *db).await?;
    scope.audit(db, id).await?;
    Ok((StatusCode::ACCEPTED, status(db, scope, id).await?))
}
