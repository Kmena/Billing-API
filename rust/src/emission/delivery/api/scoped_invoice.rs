//! API queue admission only. No worker, network access or provider configuration.
use super::*;
use crate::emission::invoice_scope::{Owner,Purpose};

pub(super) async fn request(
    pool:&PgPool, headers:&HeaderMap, target:Target, document:Uuid, correlation:Uuid, submit:bool,
) -> Result<Reply> {
lab_span!("http.submit");
#[cfg(feature="lab-multi")]
crate::activation::identify(document,target.company,None);
    let (purpose,intent)=if submit {
        (Purpose::Submit,access::DeliveryIntent::Submit)
    } else {
        (Purpose::Status,access::DeliveryIntent::Read)
    };
    let mut event=Event::delivery(intent);
    let (mut tx,owner)=Owner::open(pool,headers,target,document,purpose,&mut event).await?;
    let doc=Document{tenant:owner.grant.tenant,target,id:document,kind:Kind::Invoice};
    let actor=owner.grant.actor;
    let prior:Option<Uuid>=lab_probe!("submit.prior",fetch_optional, sqlx::query_scalar(
        "SELECT id FROM fiscal_submissions WHERE tenant_id=$1 AND company_id=$2 AND fiscal_document_id=$3
            AND environment='SANDBOX' AND document_type='INVOICE'")
        .bind(doc.tenant).bind(target.company).bind(doc.id).fetch_optional(&mut *tx).await)?;
    if submit {
        permit::document(&mut tx,doc.id,actor,false).await?;
    }
    let sid=match prior {
        Some(sid)=>sid,
        None if submit=>{
            let status:String=lab_probe!("submit.status",fetch_one, sqlx::query_scalar(
                "SELECT status::text FROM fiscal_documents WHERE id=$1 AND disposed_at IS NULL")
                .bind(doc.id).fetch_one(&mut *tx).await)?;
            if status!="READY_TO_SUBMIT" {
                return Err(conflict("FISCAL_DOCUMENT_NOT_READY_TO_SUBMIT"));
            }
            // Lock the exact installed material until command commit.
            lab_probe!("submit.lock_connection",fetch_one, sqlx::query("SELECT id FROM hacienda_connections WHERE company_id=$1 AND tenant_id=$2
                AND environment='SANDBOX' AND status='CONNECTED' FOR SHARE")
                .bind(target.company).bind(doc.tenant).fetch_one(&mut *tx).await)?;
            lab_probe!("submit.lock_cert",fetch_one, sqlx::query("SELECT id FROM fiscal_signing_certificates WHERE company_id=$1 AND tenant_id=$2
                AND environment='SANDBOX' AND status='ACTIVE' FOR SHARE")
                .bind(target.company).bind(doc.tenant).fetch_one(&mut *tx).await)?;
            let provider=access::invoice_lab::issuer::check(&owner.grant).await;
            credentials_with(&mut tx,doc,&provider).await?;
            let (signed,fp)=signed_evidence(&mut tx,doc,true).await?;
            let fp=fp.ok_or_else(blocked)?;
            if access::invoice_lab::issuer::for_signer(&owner.grant,&fp).await.is_none() {
                return Err(blocked());
            }
            owner.check(&mut tx).await?;
            let (sid,job)=enqueue(&mut tx,doc,actor,correlation,&signed).await?;
            #[cfg(feature="lab-multi")]
            crate::activation::identify(doc.id,target.company,Some(job));
            let order:String=lab_probe!("submit.insert_tls",fetch_one, sqlx::query_scalar(
                "INSERT INTO fiscal_tls_orders(job_id,document_id,company_id,tenant_id,route,
                    idempotency_key,clave,signed_sha256,association_id)
                 SELECT $1,id,company_id,tenant_id,'SIMULATOR_TLS',idempotency_key,clave,$2,origin_association_id
                   FROM fiscal_documents WHERE id=$3 AND origin_association_id=$4 AND type='INVOICE'
                    AND environment='SANDBOX' RETURNING idempotency_key")
                .bind(job).bind(&signed.digest).bind(doc.id).bind(owner.grant.association)
                .fetch_one(&mut *tx).await)?;
            if !access::invoice_lab::candidate(target,true,"invoices",&order) { return Err(blocked()); }
            permit::job(&mut tx,job,doc.id,actor,false).await?;
            sid
        },
        None=>return Err(not_found()),
    };
    // Never acknowledge a disconnected submission, or reveal one whose
    // journal belongs to a different application or transport.
    let intact:bool=lab_probe!("submit.check_link",fetch_one, sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM fiscal_submissions s JOIN fiscal_jobs j ON j.submission_id=s.id
           JOIN fiscal_tls_orders o ON o.job_id=j.id AND o.document_id=s.fiscal_document_id
            AND o.tenant_id=s.tenant_id AND o.company_id=s.company_id AND o.clave=s.clave
            AND o.signed_sha256=s.signed_xml_sha256
          WHERE s.id=$1 AND o.association_id=$2 AND o.route='SIMULATOR_TLS')")
        .bind(sid).bind(owner.grant.association).fetch_one(&mut *tx).await)?;
    if !intact { return Err(conflict("SUBMISSION_TRANSFER_REQUIRED")); }
    let mut body:Value=lab_probe!("submit.response",fetch_one, sqlx::query_scalar(include_str!("../status.sql"))
        .bind(sid).fetch_one(&mut *tx).await)?;
    if submit {
        lab_probe!("submit.audit",execute, sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,api_key_id,actor,action,resource,event_class,correlation_id)
            VALUES(gen_random_uuid(),$1,$2,$3,'api-key:'||$3::uuid::text,'submission.request',$4,'FISCAL_AUDIT',$5)")
            .bind(doc.tenant).bind(target.company).bind(actor).bind(doc.id.to_string()).bind(correlation.to_string())
            .execute(&mut *tx).await)?;
        body["jobName"]=json!(match body["status"].as_str(){
            Some("ACKNOWLEDGED"|"PROCESSING"|"POST_OUTCOME_UNKNOWN")=>"fiscal-documents.reconcile-hacienda-status",
            _=>"fiscal-documents.submit-to-hacienda"
        });
    }
    owner.check(&mut tx).await?;
    lab_probe!("commit.submit",op, tx.commit().await)?;
    Ok((if submit {StatusCode::ACCEPTED} else {StatusCode::OK},body))
}
