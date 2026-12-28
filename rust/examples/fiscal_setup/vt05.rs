//! One narrowly pinned transition from the frozen VT05 copy. The first
//! authenticated revision is the new one. The retired password is unknown.
use super::*;

const SIGNED:&str="9381d1e4631168ac7b328ec432eb1414b33ab439c17701456e3244fb937d1ddc";
const REPLY:&str="0543e7789d6c3eb812f4bcd799ca0bd91404271a1e587d97f80a141b00497a07";

pub(super) async fn initial(db:&mut sqlx::PgConnection,company:Uuid)->R<Option<String>>{
    let rows:Vec<(String,bool)>=sqlx::query_as("SELECT e.resource,
        current_database()='rf01_sandbox' AND current_user='rf01_setup' AND e.actor='fiscal-setup'
        AND e.event_class='FISCAL_AUDIT' AND e.metadata->>'previousVerifier'='UNAVAILABLE'
        AND EXISTS(SELECT FROM fiscal_tls_orders o WHERE o.company_id=e.company_id AND o.tenant_id=e.tenant_id
          AND o.route='STAG' AND o.signed_sha256=$2 AND o.response_sha256=$3 AND o.verified_at IS NOT NULL)
        FROM audit_logs e WHERE e.company_id=$1 AND e.action='fiscal-credential.adopted-vt05'")
        .bind(company).bind(SIGNED).bind(REPLY).fetch_all(db).await.map_err(db_error)?;
    match rows.as_slice(){
        []=>Ok(None),
        [(revision,true)] if !cfg!(feature="lab") && revision!="initial"=>{
            reference(company,revision)?;
            Ok(Some(revision.clone()))
        }
        _=>Err("CUSTODY_HISTORY".into()),
    }
}

async fn migrations(db:&mut sqlx::PgConnection)->R<()> {
    use sqlx::migrate::{Migrate,Migration,MigrationType};
    use std::borrow::Cow;
    let installed:Vec<(i64,Vec<u8>)>=sqlx::query_as(
        "SELECT version,checksum FROM _sqlx_migrations WHERE success ORDER BY version")
        .fetch_all(&mut *db).await.map_err(db_error)?;
    let versions:[(i64,&str);7]=[
        (401,include_str!("../../migrations/0401_receiver_series.sql")),
        (402,include_str!("../../migrations/0402_receiver_messages.sql")),
        (403,include_str!("../../migrations/0403_reconciliation.sql")),
        (601,include_str!("../../migrations/0601_receiver_artifacts.sql")),
        (701,include_str!("../../migrations/0701_delivery.sql")),
        (702,include_str!("../../migrations/0702_review.sql")),
        (703,include_str!("../../migrations/0703_tls_orders.sql")),
    ];
    required(installed.len()==versions.len() && installed.iter().zip(versions)
       .all(|((version,digest),(expected,sql))|*version==expected && *digest==sha2::Sha384::digest(sql).to_vec()),"VT05_MIGRATIONS")?;
    // SQLx applies each script as a savepoint of the outer adoption. No
    // automatic receiver-sequence provisioning or arbitrary migration path.
    for (v,name,sql) in [
        (704,"receiver tls",include_str!("../../migrations/0704_receiver_tls.sql")),
        (705,"general transport",include_str!("../../migrations/0705_general_transport.sql")),
    ] {
        let migration=Migration::new(v,Cow::Borrowed(name),MigrationType::Simple,Cow::Borrowed(sql),false);
        db.apply(&migration).await.map_err(|_|"VT05_MIGRATION")?;
    }
    Ok(())
}

pub(super) async fn adopt(db:&mut sqlx::PgConnection,company:Uuid,tenant:Uuid,input:&Value,next:&str)->R<()>{
    required(!cfg!(feature="lab") && input["revision"]=="initial" && next!="initial"
        && input.as_object().is_some_and(|map|map.len()==7)
        && input["families"]==serde_json::json!(["FE","NC","ND","TE"]),"VT05_INPUT")?;
    let granted=scopes(input)?;
    let prefix=field(input,"apiKeyPrefix")?;
    let encoded=field(input,"apiKeyHash")?;
    let phc=argon2::PasswordHash::new(encoded).map_err(|_|"M2M_FORMAT")?;
    required(prefix.len()==12 && prefix.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase())
        && encoded.starts_with("$argon2id$v=19$") && phc.salt.is_some() && phc.hash.is_some(),"M2M_FORMAT")?;
    sqlx::query("LOCK TABLE tenants,companies,fiscal_signing_certificates,hacienda_connections,
        fiscal_tls_orders,fiscal_xml_artifacts,fiscal_attempts,fiscal_issuance_points,fiscal_sequences,
        receiver_sequences,api_keys,api_key_companies,audit_logs,_sqlx_migrations IN SHARE ROW EXCLUSIVE MODE NOWAIT")
        .execute(&mut *db).await.map_err(db_error)?;
    let clean:bool=sqlx::query_scalar("SELECT current_database()='rf01_sandbox' AND current_user='rf01_setup'
        AND inet_server_addr() IS NULL AND to_regnamespace('rf01_maintenance') IS NULL
        AND (SELECT count(*)=1 FROM tenants) AND (SELECT count(*)=1 FROM companies)
        AND (SELECT count(*)=1 FROM fiscal_documents) AND (SELECT count(*)=1 FROM fiscal_submissions)
        AND (SELECT count(*)=1 FROM fiscal_jobs) AND (SELECT count(*)=1 FROM fiscal_tls_orders)
        AND (SELECT count(*)=1 FROM fiscal_signing_certificates) AND (SELECT count(*)=1 FROM hacienda_connections)
        AND (SELECT count(*)=1 FROM fiscal_sequences) AND (SELECT count(*)=1 FROM fiscal_issuance_points)
        AND (SELECT count(*)=1 FROM api_keys) AND (SELECT count(*)=1 FROM api_key_companies)
        AND NOT EXISTS(SELECT FROM receiver_messages) AND NOT EXISTS(SELECT FROM receiver_sequences)
        AND NOT EXISTS(SELECT FROM fiscal_attempts WHERE finished_at IS NULL OR result IS NULL)
        AND NOT EXISTS(SELECT FROM _sqlx_migrations WHERE NOT success)
        AND NOT EXISTS(SELECT FROM audit_logs WHERE action IN ('fiscal-credential.adopted-vt05',
            'fiscal-credential.rotated','fiscal-certificate.replaced'))")
        .fetch_one(&mut *db).await.map_err(db_error)?;
    required(clean,"VT05_BASELINE")?;
    let old:Uuid=sqlx::query_scalar("SELECT a.id FROM fiscal_documents d
        JOIN fiscal_submissions s ON s.fiscal_document_id=d.id AND s.company_id=d.company_id
          AND s.tenant_id=d.tenant_id AND s.environment=d.environment AND s.document_type=d.type AND s.clave=d.clave
        JOIN fiscal_jobs j ON j.submission_id=s.id
        JOIN fiscal_tls_orders o ON o.job_id=j.id AND o.document_id=d.id AND o.tenant_id=d.tenant_id
          AND o.company_id=d.company_id AND o.clave=d.clave AND o.idempotency_key=d.idempotency_key
        JOIN fiscal_issuance_points p ON p.id=d.issuance_point_id AND p.tenant_id=d.tenant_id AND p.company_id=d.company_id
          AND p.branch_code=d.branch_code AND p.terminal_code=d.terminal_code AND p.active AND p.is_default AND p.environment=d.environment
        JOIN fiscal_sequences q ON q.tenant_id=p.tenant_id AND q.company_id=p.company_id AND q.environment=p.environment
          AND q.branch_code=p.branch_code AND q.terminal_code=p.terminal_code AND q.document_type='INVOICE'
        JOIN api_keys a ON a.id=j.actor_id AND a.tenant_id=d.tenant_id AND a.status='ACTIVE' AND a.environment='TEST'
        JOIN api_key_companies k ON k.api_key_id=a.id AND k.company_id=d.company_id
        WHERE d.company_id=$1 AND d.tenant_id=$2 AND d.environment='SANDBOX' AND d.type='INVOICE'
          AND d.status='ACCEPTED' AND d.disposed_at IS NULL AND d.sequence_value=1 AND q.last_assigned=1 AND q.next_value=2
          AND s.status='ACCEPTED' AND j.result='ACCEPTED' AND j.owner_id IS NULL AND j.post_count=1
          AND o.route='STAG' AND o.post_reserved_at IS NOT NULL AND o.verified_at IS NOT NULL
          AND o.signed_sha256=$3 AND o.response_sha256=$4 AND s.signed_xml_sha256=$3 AND s.response_sha256=$4
          AND a.revoked_at IS NULL AND a.key_prefix<>$5 AND a.key_hash<>$6")
        .bind(company).bind(tenant).bind(SIGNED).bind(REPLY).bind(prefix).bind(encoded)
        .fetch_optional(&mut *db).await.map_err(db_error)?.ok_or("VT05_EVIDENCE")?;
    migrations(db).await?;
    let inserted=sqlx::query(r#"INSERT INTO fiscal_sequences(id,tenant_id,company_id,environment,branch_code,
        terminal_code,document_type,next_value,updated_at)
        SELECT gen_random_uuid(),tenant_id,company_id,environment,branch_code,terminal_code,k::"FiscalDocumentType",1,now()
        FROM fiscal_sequences CROSS JOIN unnest(ARRAY['CREDIT_NOTE','DEBIT_NOTE','TICKET']) types(k)
        WHERE tenant_id=$1 AND company_id=$2 AND document_type='INVOICE' AND environment='SANDBOX'"#)
        .bind(tenant).bind(company).execute(&mut *db).await.map_err(db_error)?;
    required(inserted.rows_affected()==3,"VT05_SERIES")?;
    let retired=sqlx::query("UPDATE api_keys SET status='REVOKED',revoked_at=now(),updated_at=now()
        WHERE id=$1 AND tenant_id=$2 AND status='ACTIVE' AND environment='TEST'")
        .bind(old).bind(tenant).execute(&mut *db).await.map_err(db_error)?;
    required(retired.rows_affected()==1,"VT05_M2M")?;
    let key=Uuid::new_v4();
    sqlx::query("INSERT INTO api_keys(id,tenant_id,name,environment,key_prefix,key_hash,scopes,updated_at)
        VALUES($1,$2,'RF01 SANDBOX','TEST',$3,$4,$5,now())")
        .bind(key).bind(tenant).bind(prefix).bind(encoded).bind(&granted).execute(&mut *db).await.map_err(db_error)?;
    sqlx::query("INSERT INTO api_key_companies(api_key_id,company_id) VALUES($1,$2)")
        .bind(key).bind(company).execute(&mut *db).await.map_err(db_error)?;
    sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,api_key_id,actor,action,resource,event_class,metadata)
       VALUES(gen_random_uuid(),$1,$2,$3,'fiscal-setup','fiscal-credential.adopted-vt05',$4,'FISCAL_AUDIT',
          jsonb_build_object('previousVerifier','UNAVAILABLE','retiredApiKey',$5::uuid,'environment','SANDBOX'))")
        .bind(tenant).bind(company).bind(key).bind(next).bind(old).execute(db).await.map_err(db_error)?;
    Ok(())
}
