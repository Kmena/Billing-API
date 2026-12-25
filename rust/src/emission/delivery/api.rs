use super::super::http::{correlation, response, scoped};
use super::*;
use axum::{
    Json,
    extract::{Path, State},
    http::Method,
    response::Response,
};
use std::collections::HashMap;

pub(in crate::emission) async fn submission(
    State(pool): State<PgPool>,
    Path(path): Path<HashMap<String, String>>,
    uri: axum::http::Uri,
    method: Method,
    headers: HeaderMap,
    _body: axum::body::Bytes,
) -> Response {
    let id = correlation(&headers);
    let result=async {
        let target=scoped(&path)?;
        let resource=path["resource"].as_str();
        let ty=match resource {
            "invoices"=>"INVOICE","credit-notes"=>"CREDIT_NOTE","debit-notes"=>"DEBIT_NOTE",
            "receiver-messages" if uri.path().ends_with("/reconcile")=>"RECEIVER_ACCEPT",
            _=>return Err(missing()),
        };
        let mr=resource=="receiver-messages";
        let operation=if mr {Operation::ReconcileReceiverMessage} else {kind(ty)?.operation("")};
        let key=auth::authenticate(&headers,&pool).await.map_err(|e|Denied::new(e.status().as_u16(),e.code))?;
        let mut tx=pool.begin().await?;
        sqlx::query("SELECT k.id FROM api_keys k JOIN tenants t ON t.id=k.tenant_id
             JOIN api_key_companies a ON a.api_key_id=k.id JOIN companies c ON c.id=a.company_id AND c.tenant_id=k.tenant_id
             WHERE k.id=$1 AND c.id=$2 FOR SHARE OF k,t,c,a").bind(key.id).bind(target.company).execute(&mut *tx).await?;
        let mut event=Event::new();
        // Reconciliation both acts on the command and returns its projection.
        // Authorize both under the same locks before looking up any MR. Log
        // one decision only, so a denied read cannot leave a success event.
        let grant=access::authorize(&mut tx,&key,target,operation,&mut event).await;
        event.record(&mut tx,target,operation,&grant).await?;
        let grant=match grant{Ok(allowed)=>allowed,Err(error)=>{tx.commit().await?;return Err(error)}};
        let doc=Document{tenant:grant.tenant,target,id:uuid(&path["id"])?,kind:kind(ty)?};
        let mut sid:Option<Uuid>=if mr {Some(doc.id)} else {
            sqlx::query_scalar("SELECT id FROM fiscal_submissions WHERE fiscal_document_id=$1 AND tenant_id=$2
                AND company_id=$3 AND environment::text=$4 AND document_type::text=$5")
                .bind(doc.id).bind(doc.tenant).bind(target.company).bind(target.environment.name()).bind(ty).fetch_optional(&mut *tx).await?
        };
        if method==Method::POST{
            if !permitted(target.company)||!matches!(target.environment,Environment::Sandbox){return Err(blocked())}
            if uri.path().ends_with("/submit") {
                if sid.is_none(){sid=Some(admit(&mut tx,doc,key.id,id,ty).await?)}
            } else {
                let sid=sid.ok_or_else(not_found)?;
                let reason=header(&headers,"x-review-reason")?;
                reconcile(&mut tx,doc,sid,mr,key.id,reason).await?;
            }
            sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,api_key_id,actor,action,resource,event_class,correlation_id)
               VALUES(gen_random_uuid(),$1,$2,$3,'api-key:'||$3::uuid::text,$4,$5,'FISCAL_AUDIT',$6)")
               .bind(doc.tenant).bind(target.company).bind(key.id).bind(if uri.path().ends_with("/submit"){"submission.request"}else{"submission.reconcile"})
               .bind(doc.id.to_string()).bind(id.to_string()).execute(&mut *tx).await?;
        }
        let sid=sid.ok_or_else(not_found)?;
        let mut body:Value=if mr{
            receiver::status(&mut tx,&Scope{tenant:doc.tenant,actor:key.id,target,op:operation,correlation:id},sid).await?
        }else{sqlx::query_scalar(include_str!("status.sql")).bind(sid).fetch_one(&mut *tx).await?};
        if uri.path().ends_with("/submit"){
            if !matches!(body["status"].as_str(),Some("ACCEPTED"|"REJECTED"|"SUPERSEDED"))
                && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM fiscal_jobs WHERE submission_id=$1)")
                    .bind(sid).fetch_one(&mut *tx).await? {
                return Err(conflict("SUBMISSION_TRANSFER_REQUIRED"))
            }
            body["jobName"]=json!(match body["status"].as_str(){
                Some("ACKNOWLEDGED"|"PROCESSING"|"POST_OUTCOME_UNKNOWN")=>"fiscal-documents.reconcile-hacienda-status",
                _=>"fiscal-documents.submit-to-hacienda"
            });
        }
        tx.commit().await?;
        Ok((if method==Method::GET{StatusCode::OK}else{StatusCode::ACCEPTED},body))
    }.await;
    response(id, result, false)
}
fn not_found() -> Denied {
    Denied::new(404, "FISCAL_SUBMISSION_NOT_FOUND")
}

async fn admit(
    db: &mut PgConnection,
    doc: Document,
    actor: Uuid,
    id: Uuid,
    ty: &str,
) -> Result<Uuid> {
    let status:String=sqlx::query_scalar("SELECT status::text FROM fiscal_documents WHERE id=$1 AND tenant_id=$2 AND company_id=$3 AND type::text=$4
        AND environment='SANDBOX' AND disposed_at IS NULL FOR UPDATE").bind(doc.id).bind(doc.tenant).bind(doc.target.company).bind(ty)
        .fetch_optional(&mut *db).await?.ok_or_else(||Denied::new(404,"FISCAL_DOCUMENT_NOT_FOUND"))?;
    if let Some(sid)=sqlx::query_scalar("SELECT id FROM fiscal_submissions WHERE fiscal_document_id=$1 AND tenant_id=$2 AND company_id=$3 AND document_type::text=$4
        AND environment='SANDBOX'").bind(doc.id).bind(doc.tenant).bind(doc.target.company).bind(ty).fetch_optional(&mut *db).await?{return Ok(sid)}
    if status != "READY_TO_SUBMIT" {
        return Err(conflict("FISCAL_DOCUMENT_NOT_READY_TO_SUBMIT"));
    }
    credentials(db, doc).await?;
    let signed = eligible(db, doc, true).await?;
    let sid:Uuid=sqlx::query_scalar("INSERT INTO fiscal_submissions(id,tenant_id,company_id,fiscal_document_id,environment,document_type,
        clave,signed_xml_sha256,signed_xml_storage_key,status,next_attempt_at,updated_at)
        SELECT gen_random_uuid(),d.tenant_id,d.company_id,d.id,d.environment,d.type,d.clave,x.signed_xml_sha256,x.signed_xml_storage_key,
        'QUEUED',timezone('UTC',now()),timezone('UTC',now()) FROM fiscal_documents d JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=d.id
        WHERE d.id=$1 AND x.signed_xml_sha256=$2 AND x.signing_certificate_id=$3 AND x.signature_verified_at IS NOT NULL RETURNING id")
        .bind(doc.id).bind(signed.digest).bind(signed.certificate).fetch_one(&mut *db).await?;
    sqlx::query("INSERT INTO fiscal_jobs(id,submission_id,actor_id,phase,correlation_id,policy) VALUES(gen_random_uuid(),$1,$2,'TOKEN',$3,$4)")
        .bind(sid).bind(actor).bind(id).bind(policy()?).execute(db).await?;
    Ok(sid)
}

async fn reconcile(
    db: &mut PgConnection,
    doc: Document,
    sid: Uuid,
    mr: bool,
    actor: Uuid,
    reason: Option<&str>,
) -> Result<()> {
    let row=sqlx::query("SELECT j.id,j.result,w.status,w.document_status,j.policy FROM fiscal_work w JOIN fiscal_jobs j ON j.id=w.id WHERE w.tenant_id=$1 AND w.company_id=$2 AND w.environment='SANDBOX'
        AND CASE WHEN $3 THEN j.receiver_message_id ELSE j.submission_id END=$4 FOR UPDATE OF j")
        .bind(doc.tenant).bind(doc.target.company).bind(mr).bind(sid).fetch_optional(&mut *db).await?.ok_or_else(not_found)?;
    let job: Uuid = row.try_get("id")?;
    if matches!(
        row.try_get::<&str, _>("status")?,
        "ACCEPTED" | "REJECTED" | "FINISHED" | "SUPERSEDED"
    ) {
        return Err(conflict("FISCAL_SUBMISSION_ALREADY_TERMINAL"));
    }
    if matches!(
        row.try_get::<Option<&str>, _>("document_status")?,
        Some("ACCEPTED" | "REJECTED" | "SUPERSEDED")
    ) {
        return Err(conflict("FISCAL_SUBMISSION_ALREADY_TERMINAL"));
    }
    match row.try_get::<Option<&str>, _>("result")? {
        None => return Ok(()), // reuse the live cursor, including its Retry-After
        Some("REVIEW") => {}
        _ => return Err(conflict("FISCAL_SUBMISSION_ALREADY_TERMINAL")),
    }
    let reason = reason
        .filter(|s| {
            matches!(
                *s,
                "PROVIDER_RECOVERED" | "VERIFY_RECEIPT" | "CREDENTIALS_RESTORED"
            )
        })
        .ok_or_else(|| bad("REVIEW_REASON_REQUIRED"))?;
    validate_policy(
        &row.try_get::<Option<Value>, _>("policy")?
            .ok_or_else(blocked)?,
    )?;
    let grant = sqlx::query(include_str!("review.sql"))
        .bind(job)
        .bind(actor)
        .bind(reason)
        .execute(&mut *db)
        .await?;
    if grant.rows_affected() != 1 {
        return Err(conflict("FISCAL_REVIEW_UNAVAILABLE"));
    }
    let projected = if mr {
        sqlx::query("UPDATE receiver_messages m SET delivery_status=CASE WHEN j.continuation='QUERY' THEN 'RECONCILING' ELSE 'QUEUED' END
            FROM fiscal_jobs j WHERE j.id=$1 AND m.id=j.receiver_message_id AND m.delivery_status='MANUAL_REVIEW'")
            .bind(job).execute(&mut *db).await?
    } else {
        sqlx::query(r#"UPDATE fiscal_submissions s SET status=(CASE WHEN j.continuation='QUERY' THEN 'POST_OUTCOME_UNKNOWN'
            ELSE 'QUEUED' END)::"FiscalSubmissionStatus",next_attempt_at=timezone('UTC',j.run_at),
            updated_at=timezone('UTC',now()),version=s.version+1 FROM fiscal_jobs j
            WHERE j.id=$1 AND s.id=j.submission_id AND s.status='MANUAL_REVIEW_REQUIRED'"#)
            .bind(job).execute(&mut *db).await?
    };
    if projected.rows_affected() != 1 {
        return Err(conflict("FISCAL_REVIEW_UNAVAILABLE"));
    }
    Ok(())
}

pub(in crate::emission) async fn callback(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let id = correlation(&headers);
    let result=async{
        let clave=body["clave"].as_str().filter(|s|digits(s,50)).ok_or_else(||bad("HACIENDA_CALLBACK_INVALID_CLAVE"))?;
        // An unsigned hint can only recover an existing inquiry. Never trust
        // payload status, lift a rate limit, or revive a terminal decision.
        let seq=body.get("consecutivoReceptor").map(|v|v.as_str().filter(|s|digits(s,20)).ok_or_else(||bad("INVALID_SEQUENCE"))).transpose()?;
        let company=env::var("BILLING_STAG_ALLOWED_COMPANY_ID").ok().and_then(|s|Uuid::parse_str(&s).ok()).filter(|c|permitted(*c)).ok_or_else(blocked)?;
        let count=sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,actor,action,resource,event_class,correlation_id)
        SELECT gen_random_uuid(),tenant_id,company_id,'callback','submission.callback',id::text,'FISCAL_AUDIT',$3
        FROM fiscal_work WHERE clave=$1 AND environment='SANDBOX' AND result IS NULL AND post_count>0 AND company_id=$4
        AND CASE WHEN $2::text IS NULL THEN submission_id IS NOT NULL ELSE receiver_message_id IS NOT NULL AND sequence=$2 END")
            .bind(clave).bind(seq).bind(id.to_string()).bind(company).execute(&pool).await?.rows_affected();
        Ok((StatusCode::OK,json!({"accepted":true,"enqueued":count==1})))
    }.await;
    response(id, result, false)
}
