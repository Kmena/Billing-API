//! Operator-supplied, fail-closed SANDBOX permit. The caller cannot set or
//! extend this grant via HTTP. No raw grant is written to the queue or logs.
use super::*;
use serde::Deserialize;
use sha2::{Digest,Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
struct Approval {
    tenant: String,
    company: String,
    actor: String,
    environment: String,
    origin: String,
    kind: String,
    variant: String,
    operation: String,
    order: String,
    request_sha256: String,
    total: String,
    valid_from: i64,
    expires_at: i64,
    // A later window is never inherited by an unsent command.
    #[serde(default)]
    query_only: bool,
}

fn canonical(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == value)
}

fn prefix(origin:&str, kind:&str, variant:&str) -> Option<&'static str> {
    match (origin, kind, variant) {
        ("AFILIACIONES","INVOICE","FE") => Some("cobros-"),
        ("BILLING","INVOICE","FE") => Some("rust-fe-"),
        ("BILLING","CREDIT_NOTE","TOTAL"|"PARTIAL") => Some("rust-nc-"),
        ("BILLING","DEBIT_NOTE","INCREASE") => Some("rust-nd-"),
        ("BILLING","TICKET","IDENTIFIED"|"ANONYMOUS") => Some("rust-te-"),
        ("BILLING","RECEIVER_ACCEPT","05") |
        ("BILLING","RECEIVER_PARTIAL","06") |
        ("BILLING","RECEIVER_REJECT","07") => Some("rust-mr-"),
        _ => None,
    }
}

impl Approval {
    fn valid(&self, now:i64) -> bool {
        [self.tenant.as_str(), &self.company, &self.actor].into_iter().all(canonical)
            && self.environment == "SANDBOX"
            && self.valid_from <= now && now < self.expires_at
            && self.operation == format!("fiscal-document.create.{}", self.kind.to_ascii_lowercase())
            && prefix(&self.origin,&self.kind,&self.variant)
                .and_then(|p| self.order.strip_prefix(p)).is_some_and(canonical)
            && self.request_sha256.len() == 64 && self.request_sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && payload::units(&json!(self.total)).is_ok_and(|n| n > 0)
    }

    fn matches(&self, tenant:Uuid, company:Uuid, actor:Uuid, kind:&str, variant:&str, key:&str,
               request:&str, total:&str, now:i64) -> bool {
        self.valid(now) && self.tenant == tenant.to_string() && self.company == company.to_string()
            && self.actor == actor.to_string() && self.kind == kind && self.variant == variant
            && self.order == key && self.request_sha256 == request
            && payload::units(&json!(total)).is_ok_and(|value|
                payload::units(&json!(self.total)).is_ok_and(|allowed| value == allowed))
    }
}

fn now() -> i64 { chrono::Utc::now().timestamp() }

fn read() -> Option<(Approval,String)> {
    if cfg!(feature="lab") { return None; }
    let raw = env::var("BILLING_STAG_AUTHORIZATION").ok()?;
    let approval: Approval = serde_json::from_str(&raw).ok()?;
    if !approval.valid(now()) || env::var("BILLING_STAG_ORDER_IDEMPOTENCY").ok()? != approval.order
        || env::var("BILLING_STAG_ALLOWED_COMPANY_ID").ok()? != approval.company {
        return None;
    }
    let identity=payload::digest(&json!([
        approval.tenant,approval.company,approval.actor,approval.environment,approval.origin,
        approval.kind,approval.variant,approval.operation,approval.order,approval.request_sha256,approval.total
    ]));
    Some((approval, identity))
}

pub(super) fn order() -> Option<String> { read().map(|(a,_)|a.order) }
#[cfg(not(feature = "lab"))]
pub(super) fn preflight(tenant: Uuid, company: Uuid, actor: Uuid, order: &str,
                        request: &str, total: &str) -> bool {
    read().is_some_and(|(a, _)| a.query_only && a.origin == "BILLING"
        && a.matches(tenant, company, actor, "INVOICE", "FE", order, request, total, now()))
}
pub(super) fn fingerprint() -> Option<String> { read().map(|(_,h)|h) }
pub(super) fn matches_kind(kind:&str) -> bool {
    read().is_some_and(|(a,_)| a.kind == kind || (kind == "RECEIVER_MESSAGE" && a.kind.starts_with("RECEIVER_")))
}

pub(in crate::emission) fn create(scope:&Scope<'_>, variant:&str, key:&str, hash:&str, total:&str) -> Result<()> {
    if cfg!(feature="lab") { return Ok(()); }
    let (a,_) = read().ok_or_else(blocked)?;
    if a.query_only || !matches!(scope.target.environment, Environment::Sandbox) || route()!=Some("STAG") ||
        !a.matches(scope.tenant,scope.company(),scope.actor,scope.kind(),variant,key,hash,total,now()) {
        return Err(blocked());
    }
    Ok(())
}

// The trusted create transaction checks the normalized command and its SQL
// projection before sealing the immutable document. Subsequent checks use
// that seal, not a second copy of the caller-controlled request hash.
pub(in crate::emission) async fn bind(
    db:&mut PgConnection, scope:&Scope<'_>, id:Uuid, command:&Value, expected:Value,
) -> Result<()> {
    if cfg!(feature="lab") { return Ok(()); }
    let mr=matches!(scope.op,Operation::Respond{..});
    let hash=if mr {
        let mut sorted=command.clone();
        sorted.sort_all_objects();
        payload::digest(&sorted)
    } else {payload::request(scope,command)};
    let (a,grant)=read().ok_or_else(blocked)?;
    if a.query_only || hash!=a.request_sha256 || scope.kind()!=a.kind || scope.tenant.to_string()!=a.tenant ||
        scope.company().to_string()!=a.company || route()!=Some("STAG") {
        return Err(blocked());
    }
    check(db,id,scope.actor,mr,&a,&grant,Some(expected)).await
}

pub(in crate::emission) async fn document(db:&mut PgConnection,id:Uuid,actor:Uuid,mr:bool) -> Result<()> {
    if cfg!(feature="lab") { return Ok(()); }
    let (a,grant)=read().ok_or_else(blocked)?;
    if route()!=Some("STAG") { return Err(blocked()); }
    check(db,id,actor,mr,&a,&grant,None).await?;
    // Recovery must prove both the signed bytes and the external seal. A
    // stripped index or missing audit is not a new opportunity to sign.
    let signed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM audit_logs WHERE resource=$1 AND action='fiscal-order.signed')
        OR EXISTS(SELECT FROM receiver_artifacts WHERE message_id=$2 AND kind='SIGNED_XML')
        OR EXISTS(SELECT FROM fiscal_artifacts WHERE fiscal_document_id=$2 AND type='SIGNED_XML')
        OR EXISTS(SELECT FROM fiscal_xml_artifacts WHERE fiscal_document_id=$2 AND signed_xml_sha256 IS NOT NULL)")
        .bind(id.to_string()).bind(id).fetch_one(&mut *db).await?;
    if signed || a.query_only {
        let doc=Document{tenant:uuid(&a.tenant)?,target:Target{company:uuid(&a.company)?, environment:Environment::Sandbox},
            id,kind:kind(&a.kind)?};
        let bytes=doc.existing(db).await?.ok_or_else(blocked)?;
        signature(db,id,&bytes,false).await?;
    }
    Ok(())
}

async fn check(db:&mut PgConnection,id:Uuid,actor:Uuid,mr:bool,a:&Approval,grant:&str,expected:Option<Value>) -> Result<()> {
    let query = if mr {
        "SELECT m.tenant_id, m.company_id, m.api_key_id, 'RECEIVER_'||m.decision AS kind,
         substring(m.receiver_sequence,9,2) AS variant, 'rust-mr-'||k.key::text AS command,
         m.request_hash, trim_scale(m.total)::text AS total,
         encode(sha256(convert_to(jsonb_build_array(to_jsonb(m)-'delivery_status'-'hacienda_status'-'created_at',
            extract(epoch FROM m.created_at))::text,'UTF8')),'hex') AS content
         FROM receiver_messages m
         JOIN receiver_message_keys k ON k.operation_id=m.id AND k.tenant_id=m.tenant_id AND k.company_id=m.company_id
            AND k.environment=m.environment AND 'rust-mr-'||k.key::text=$2
         WHERE m.id=$1 AND m.environment='SANDBOX' AND m.decision=m.order_body->>'decision'
           AND m.reason IS NOT DISTINCT FROM m.order_body->>'reason'
           AND m.authorization_id=m.order_body->>'authorizationId'
           AND ($3::jsonb IS NULL OR (m.order_body=$3->'body' AND m.invoice_key=$3->>'invoice'
             AND m.receiver_sequence=$3->>'number' AND m.issuance_point_id=($3->>'point')::uuid
             AND m.tax=($3->>'tax')::numeric AND m.total=($3->>'total')::numeric))
           FOR SHARE OF m,k"
    } else {
        "SELECT d.tenant_id,d.company_id,k.api_key_id,d.type::text AS kind, CASE d.type
          WHEN 'INVOICE' THEN 'FE' WHEN 'TICKET' THEN CASE WHEN d.receiver_snapshot IS NULL OR d.receiver_snapshot='null'::jsonb
           THEN 'ANONYMOUS' ELSE 'IDENTIFIED' END ELSE d.reference_snapshot->>'adjustment' END AS variant,
          d.idempotency_key AS command,d.request_hash,d.totals->>'totalAmount' AS total,
          encode(sha256(convert_to((to_jsonb(d)-'status'-'updated_at')::text,'UTF8')),'hex') AS content
         FROM fiscal_documents d JOIN fiscal_idempotency_keys k ON k.tenant_id=d.tenant_id AND k.company_id=d.company_id
           AND k.operation='fiscal-document.create.'||lower(d.type::text) AND k.key=d.idempotency_key
           AND k.request_hash=d.request_hash AND k.fiscal_document_id=d.id AND k.status='COMPLETED'
         WHERE d.id=$1 AND d.environment='SANDBOX' AND d.idempotency_key=$2 AND d.disposed_at IS NULL
          AND ($3::jsonb IS NULL OR (d.lines=$3->'body'->'lines' AND d.issuer_snapshot=$3->'issuer'
           AND d.receiver_snapshot IS NOT DISTINCT FROM $3->'body'->'receiver' AND d.totals=$3->'totals'
           AND d.currency=$3->'body'->>'currency' AND d.exchange_rate IS NOT DISTINCT FROM ($3->'body'->>'exchangeRate')::numeric
           AND d.sale_condition=$3->'body'->>'saleCondition'
           AND d.credit_term_days IS NOT DISTINCT FROM ($3->'body'->>'creditTermDays')::int
           AND d.payment_method IS NOT DISTINCT FROM $3->'body'->>'paymentMethod'
           AND d.source_fiscal_document_id IS NOT DISTINCT FROM ($3->>'source')::uuid
           AND coalesce(d.reference_snapshot,'null'::jsonb)=$3->'reference'
           AND d.clave=$3->>'clave' AND d.consecutive=$3->>'number' AND d.issuance_point_id=($3->>'point')::uuid
           AND d.issue_date=($3->>'date')::timestamptz AT TIME ZONE 'UTC'))
          FOR SHARE OF d,k"
    };
    let row=sqlx::query(query).bind(id).bind(&a.order).bind(&expected).fetch_optional(&mut *db).await?.ok_or_else(blocked)?;
    if actor!=row.try_get::<Uuid,_>("api_key_id")? ||
       !a.matches(row.try_get("tenant_id")?,row.try_get("company_id")?,actor,row.try_get("kind")?,
         row.try_get("variant")?,row.try_get("command")?,row.try_get("request_hash")?,row.try_get("total")?,now()) {
        return Err(blocked());
    }
    let mut proof=json!({"authorizationSha256":grant,"contentSha256":row.try_get::<&str,_>("content")?});
    if expected.is_some() {
        proof["validFrom"]=json!(a.valid_from);
        proof["expiresAt"]=json!(a.expires_at);
    }
    seal(db,id,a,"fiscal-order.bound",&proof,expected.is_some()).await
}

// Append-only fiscal audit is a separate integrity anchor. Require exactly
// one matching record: missing, duplicated or ambiguous evidence fails closed.
async fn seal(db:&mut PgConnection,id:Uuid,a:&Approval,action:&str,proof:&Value,initial:bool)->Result<()> {
    if initial {
        sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,api_key_id,actor,action,resource,event_class,metadata)
            VALUES(gen_random_uuid(),$1::text::uuid,$2::text::uuid,$3::text::uuid,'api-key:'||$3,$4,$5,'FISCAL_AUDIT',$6)")
            .bind(&a.tenant).bind(&a.company).bind(&a.actor).bind(action).bind(id.to_string()).bind(proof)
            .execute(&mut *db).await?;
    }
    let items:Vec<Value>=sqlx::query_scalar("SELECT metadata FROM audit_logs
        WHERE tenant_id=$1::text::uuid AND company_id=$2::text::uuid AND api_key_id=$3::text::uuid
          AND action=$4 AND resource=$5 AND event_class='FISCAL_AUDIT' FOR SHARE")
        .bind(&a.tenant).bind(&a.company).bind(&a.actor).bind(action).bind(id.to_string())
        .fetch_all(&mut *db).await?;
    let [one]=items.as_slice() else {return Err(blocked())};
    if action=="fiscal-order.bound" && !initial {
        let start=one["validFrom"].as_i64().ok_or_else(blocked)?;
        let end=one["expiresAt"].as_i64().ok_or_else(blocked)?;
        let mut original=proof.clone();
        original["validFrom"]=json!(start);
        original["expiresAt"]=json!(end);
        if &original!=one || start>=end {return Err(blocked())}
        if a.query_only {
            if a.valid_from<end {return Err(blocked())}
            // Require a prior, irrevocable POST reservation and the original
            // cursor. A crashed POST lease can only finish as uncertain.
            sqlx::query("SELECT j.id FROM fiscal_jobs j JOIN fiscal_tls_orders o ON o.job_id=j.id
               WHERE coalesce(o.document_id,o.receiver_message_id)=$1 AND o.route='STAG'
                 AND j.actor_id=$2::text::uuid AND o.idempotency_key=$3 AND j.policy->>'authorizationSha256'=$4
                 AND o.post_reserved_at IS NOT NULL AND o.post_lease IS NOT NULL AND j.post_count=1
                 AND o.signed_sha256 IS NOT NULL AND (j.phase='QUERY' OR (j.phase='TOKEN' AND j.continuation='QUERY')
                   OR (j.phase='POST' AND (j.result='REVIEW' OR (j.owner_id IS NOT NULL AND j.lease_until<=clock_timestamp()))))")
               .bind(id).bind(&a.actor).bind(&a.order).bind(&proof["authorizationSha256"].as_str().ok_or_else(blocked)?)
               .fetch_optional(db).await?.ok_or_else(blocked)?;
        } else if start!=a.valid_from || end!=a.expires_at {return Err(blocked())}
    } else if one!=proof {return Err(blocked())}
    Ok(())
}

pub(in crate::emission) async fn signature(db:&mut PgConnection,id:Uuid,signed:&signing::Signed,initial:bool)->Result<()> {
    if cfg!(feature="lab") {return Ok(())}
    let (a,grant)=read().ok_or_else(blocked)?;
    if initial {
        check(db,id,uuid(&a.actor)?,a.kind.starts_with("RECEIVER_"),&a,&grant,None).await?;
    }
    let sha=format!("{:x}",Sha256::digest(&signed.bytes));
    if (initial && a.query_only) || signed.digest!=sha {return Err(blocked())}
    // The signer has already verified the signed payload against the rendered
    // XML. Compare its exact bytes with the locked artifact and metadata.
    let sql=if a.kind.starts_with("RECEIVER_") {
        "SELECT r.storage_key FROM receiver_artifacts r WHERE r.message_id=$1 AND r.kind='SIGNED_XML'
           AND r.sha256=$2 AND r.size_bytes=$3 AND r.signing_certificate_id=$4
           AND r.tenant_id=$5::text::uuid AND r.company_id=$6::text::uuid AND r.environment='SANDBOX' FOR SHARE"
    } else {
        "SELECT r.storage_key FROM fiscal_artifacts r JOIN fiscal_xml_artifacts x
           ON x.fiscal_document_id=r.fiscal_document_id AND x.tenant_id=r.tenant_id AND x.company_id=r.company_id
           AND x.environment='SANDBOX' AND x.signed_xml_sha256=r.sha256 AND x.signed_xml_storage_key=r.storage_key
           AND x.xsd_validation_status='VALID' AND x.signature_verified_at IS NOT NULL
         WHERE r.fiscal_document_id=$1 AND r.type='SIGNED_XML' AND r.superseded_at IS NULL
           AND r.sha256=$2 AND r.size_bytes=$3 AND x.signing_certificate_id=$4
           AND r.tenant_id=$5::text::uuid AND r.company_id=$6::text::uuid FOR SHARE OF r,x"
    };
    let rows=sqlx::query(sql).bind(id).bind(&sha).bind(signed.bytes.len() as i32).bind(signed.certificate)
        .bind(&a.tenant).bind(&a.company).fetch_all(&mut *db).await?;
    if rows.len()!=1 {return Err(blocked())}
    let proof=json!({"authorizationSha256":grant,"certificate":signed.certificate.to_string(),"signedSha256":sha});
    seal(db,id,&a,"fiscal-order.signed",&proof,initial).await
}

pub(in crate::emission) async fn job(db:&mut PgConnection, job:Uuid, id:Uuid, actor:Uuid, mr:bool) -> Result<()> {
    if cfg!(feature="lab") { return Ok(()); }
    let (a,sha) = read().ok_or_else(blocked)?;
    if route()!=Some("STAG") {return Err(blocked())}
    // PREPARE_MR is fenced twice while its XML is staged in memory. Require
    // the seal and exact TLS digest here. The journal verifies published bytes
    // before advancing, and eligible() verifies them again before every call.
    check(db,id,actor,mr,&a,&sha,None).await?;
    sqlx::query("SELECT w.id FROM fiscal_work w JOIN fiscal_tls_orders o ON w.id=o.job_id
        WHERE w.id=$1 AND w.document_id=$2 AND w.actor_id=$3 AND w.tenant_id::text=$4 AND w.company_id::text=$5
          AND w.kind=$6 AND o.idempotency_key=$7 AND o.route='STAG' AND w.policy->>'transport'='STAG'
          AND w.policy->>'authorizationSha256'=$8 AND w.environment='SANDBOX'
          AND o.company_id=w.company_id AND o.tenant_id=w.tenant_id AND o.clave=w.clave
          AND ($9::bigint<=extract(epoch FROM clock_timestamp()) AND extract(epoch FROM clock_timestamp())<$10::bigint)
          AND ((w.phase='PREPARE_MR' AND w.receiver_message_id IS NOT NULL AND o.signed_sha256 IS NULL)
             OR EXISTS (SELECT FROM audit_logs e WHERE e.action='fiscal-order.signed'
               AND e.tenant_id=w.tenant_id AND e.company_id=w.company_id AND e.api_key_id=w.actor_id
               AND e.resource=w.document_id::text AND e.metadata->>'authorizationSha256'=$8
               AND e.metadata->>'signedSha256'=o.signed_sha256))
          AND ((o.document_id=w.document_id AND o.signed_sha256=w.signed_digest)
           OR (o.receiver_message_id=w.receiver_message_id AND w.sequence=o.receiver_sequence))")
        .bind(job).bind(id).bind(actor).bind(&a.tenant).bind(&a.company).bind(&a.kind)
        .bind(&a.order).bind(sha).bind(a.valid_from).bind(a.expires_at)
        .fetch_optional(db).await?.ok_or_else(blocked)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cl02_exact_authorization_all_families() {
        let tenant=Uuid::new_v4();
        let company=Uuid::new_v4();
        let actor=Uuid::new_v4();
        let hash="e".repeat(64);
        for (origin,kind,variant,prefix) in [
            ("AFILIACIONES","INVOICE","FE","cobros"),
            ("BILLING","INVOICE","FE","rust-fe"),
            ("BILLING","CREDIT_NOTE","TOTAL","rust-nc"),
            ("BILLING","CREDIT_NOTE","PARTIAL","rust-nc"),
            ("BILLING","DEBIT_NOTE","INCREASE","rust-nd"),
            ("BILLING","TICKET","IDENTIFIED","rust-te"),
            ("BILLING","TICKET","ANONYMOUS","rust-te"),
            ("BILLING","RECEIVER_ACCEPT","05","rust-mr"),
            ("BILLING","RECEIVER_PARTIAL","06","rust-mr"),
            ("BILLING","RECEIVER_REJECT","07","rust-mr"),
        ] {
            let key=format!("{prefix}-{}",Uuid::new_v4());
            let original=json!({
                "tenant":tenant.to_string(), "company":company.to_string(), "actor":actor.to_string(),
                "environment":"SANDBOX", "origin":origin, "kind":kind, "variant":variant,
                "order":key, "operation":format!("fiscal-document.create.{}",kind.to_ascii_lowercase()),
                "requestSha256":hash, "total":"113.00", "validFrom":100, "expiresAt":130
            });
            let allowed=|body:&Value,now:i64|serde_json::from_value::<Approval>(body.clone())
                .is_ok_and(|grant|grant.matches(tenant,company,actor,kind,variant,&key,&hash,"113",now));
            assert!(allowed(&original,100) && allowed(&original,129));
            assert!(!allowed(&original,99) && !allowed(&original,130));
            for field in original.as_object().unwrap().keys() {
                let mut missing=original.clone();
                missing.as_object_mut().unwrap().remove(field);
                assert!(!allowed(&missing,100));
            }
            for (field,value) in [
                ("tenant",Uuid::new_v4().to_string()),("company",Uuid::new_v4().to_string()),
                ("actor",Uuid::new_v4().to_string()),("total","113.01".into()),
                ("origin","CAJA".into()),("environment","PRODUCTION".into()),
                ("kind","OTHER".into()),("variant","OTHER".into()),
                ("operation","update".into()),("order",format!("cash-sale-{}",Uuid::new_v4())),
                ("order",format!("{prefix}-{}",Uuid::new_v4())),
                ("requestSha256","a".repeat(64)), ("extra","untrusted".into())
            ] {
                let mut changed=original.clone();
                changed[field]=json!(value);
                assert!(!allowed(&changed,100),"{kind} {variant} {field}");
            }
        }
    }

    #[test]
    fn cl02_no_alias_or_crossed_variant() {
        for (kind,variant) in [("INVOICE","ANONYMOUS"),("RECEIVER_ACCEPT","07"),
            ("TICKET","05"),("CREDIT_NOTE","INCREASE"),("DEBIT_NOTE","TOTAL"),
            ("RECEIVER_MESSAGE","05"),("CREDIT_NOTE","TE")] {
            assert!(prefix("BILLING",kind,variant).is_none());
        }
        assert!(prefix("AFILIACIONES","TICKET","ANONYMOUS").is_none());
    }
}

#[cfg(all(test,not(feature="lab")))]
mod persisted;
