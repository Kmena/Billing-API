//! Internal, offline SANDBOX maintenance. No HTTP endpoint, queue writer,
//! secret output, fixture key, implicit grant or link to a delivery process.
//! External custody injects the same process-local references as the worker.
use billing_read::{access::{Denied,Environment,Target},emission::{self,signing}};
use serde_json::Value;
use sha2::{Digest,Sha256};
use sqlx::{PgPool,postgres::{PgConnectOptions,PgPoolOptions}};
use std::{env,io::Read};
use uuid::Uuid;
#[path="fiscal_setup/vt05.rs"]
mod vt05;
include!(concat!(env!("OUT_DIR"),"/fiscal_issuer.rs"));

fn required(ok:bool, why:&str) -> R<()> { if ok { Ok(()) } else { Err(why.into()) } }

fn reference(company:Uuid, revision:&str) -> R<String> {
    let base=format!("hacienda-conn/{company}/SANDBOX");
    if revision=="initial" {return Ok(base)}
    let id=Uuid::parse_str(revision).map_err(|_|"REVISION")?;
    required(!id.is_nil() && id.to_string()==revision,"REVISION")?;
    Ok(format!("{base}/{revision}"))
}

fn material(reference:&str, identity:&str) -> R<String> {
    let value:Value=serde_json::from_str(&env::var(reference).map_err(|_|"MISSING_REFERENCE")?)
        .map_err(|_|"REFERENCE")?;
    let username=field(&value,"username")?;
    let password=field(&value,"password")?;
    required([username,password].iter().all(|v| v.len()<=4096&&!v.chars().any(char::is_control)),"CREDENTIAL")?;
    if cfg!(feature="lab") {
        required(username=="synthetic@invalid.test","LAB_CREDENTIAL")?;
    } else {
        let name=username.to_ascii_lowercase();
        let local=name.strip_suffix("@stag.comprobanteselectronicos.go.cr")
            .and_then(|s|s.strip_prefix("cpf")).ok_or("IDENTITY")?.replace('-',"");
        required(identity.len()==9 && local.bytes().all(|b|b.is_ascii_digit()) &&
            local.trim_start_matches('0')==identity, "IDENTITY")?;
    }
    Ok(password.to_string())
}

fn resources() -> R<()> {
    // Digest the deployment itself. The packaged RF-01 profile is pinned,
    // independently of any alternative XSD profile under fiscal review.
    for (name,expected) in [
        ("xml-schemas/v4.4/FacturaElectronica.xsd","d384afef665573606f6499b2182d6070850ada8c93bc40fa7f0f3901a25b9cc8"),
        ("xml-schemas/v4.4/NotaCreditoElectronica.xsd","a86a86d2f3ad85d050b85b09fd6b8d450beed76f6dcdbe60e0dfe259b3f97ef7"),
        ("xml-schemas/v4.4/NotaDebitoElectronica.xsd","879b782ce33e91bdca3b7d2dc33642b51dc6b45bc8a15a85c0ee22cc594cee4a"),
        ("xml-schemas/v4.4/TiqueteElectronico.xsd","aaa273b368997d47214c92455c22b851cb5ab6ef105dc571233268c1ef5fd6c7"),
        ("xml-schemas/v4.4/MensajeReceptor.xsd","e1531d77795846bb49df14add8d39b4b8c67f0b898942f52dd671d9ad2b8a805"),
        ("xmldsig-core-schema.xsd","d102ad3df7664c307e0c2c776ba4a90513b1969974d8a940bae1a77f9f21e15d"),
        ("signature-policy-v4.4.pdf","0d6c629f5c5639e23c3ae5905dace1e158cb5806822c003de787a6ec3321d21f"),
    ] {
        let current=std::fs::read(std::path::Path::new("/opt/billing").join(name)).map_err(|_|"PACKAGE_MISSING")?;
        required(hash(&current)==expected,"PACKAGE_DRIFT")?;
    }
    Ok(())
}

fn scopes(body:&Value) -> R<Vec<String>> {
    let kinds=body["families"].as_array().ok_or("FAMILIES")?;
    let mut granted=Vec::new();
    for name in kinds {
        let scope=match name.as_str() {
            Some("FE")=>"invoices",Some("NC")=>"credit-notes",Some("ND")=>"debit-notes",
            Some("TE")=>"tickets",Some("MR")=>"receiver-messages",_=>return Err("FAMILIES".into()),
        };
        for action in ["read","write"] {
            let item=format!("{scope}:{action}");
            required(!granted.contains(&item),"FAMILIES")?;
            granted.push(item);
        }
    }
    required(!granted.is_empty(),"FAMILIES")?;
    Ok(granted)
}

// Owner-only history. Neither the API nor fiscal audit may receive a
// password verifier. UUID revisions are immutable, ordinal is monotone.
// Absence of this private history is not proof of a fresh credential.
async fn history(db:&mut sqlx::PgConnection, company:Uuid, current:&str, next:Option<&str>, password:&str, enroll:bool)->R<()> {
    use argon2::{Argon2,PasswordHasher,PasswordVerifier,password_hash::{SaltString,Error}};
    if enroll {
        sqlx::raw_sql("CREATE SCHEMA rf01_maintenance AUTHORIZATION CURRENT_USER;
           REVOKE ALL ON SCHEMA rf01_maintenance FROM PUBLIC;
           CREATE TABLE rf01_maintenance.versions(
             company uuid NOT NULL, ordinal bigint PRIMARY KEY, revision text UNIQUE NOT NULL, verifier text NOT NULL);
           REVOKE ALL ON TABLE rf01_maintenance.versions FROM PUBLIC;")
           .execute(&mut *db).await.map_err(db_error)?;
    }
    let private:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_namespace n JOIN pg_class t ON t.relnamespace=n.oid
        WHERE n.nspname='rf01_maintenance' AND t.relname='versions' AND pg_get_userbyid(n.nspowner)=current_user
        AND pg_get_userbyid(t.relowner)=current_user AND NOT EXISTS(
          SELECT FROM aclexplode(coalesce(n.nspacl,acldefault('n',n.nspowner))) a WHERE a.grantee<>n.nspowner)
        AND NOT EXISTS(SELECT FROM aclexplode(coalesce(t.relacl,acldefault('r',t.relowner))) a WHERE a.grantee<>t.relowner))")
        .fetch_one(&mut *db).await.map_err(db_error)?;
    required(private,"CUSTODY_HISTORY")?;
    let rows:Vec<(i64,String,String)>=sqlx::query_as("SELECT ordinal,revision,verifier FROM rf01_maintenance.versions
        WHERE company=$1 ORDER BY ordinal FOR UPDATE").bind(company).fetch_all(&mut *db).await.map_err(db_error)?;
    let n=rows.len() as i64;
    let rotations:i64=sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE company_id=$1 AND action='fiscal-credential.rotated'")
        .bind(company).fetch_one(&mut *db).await.map_err(db_error)?;
    required(if enroll {n==0 && rotations==0} else {
        n==rotations+1 && rows.last().is_some_and(|(_,revision,_)|revision==current)
    },"CUSTODY_HISTORY")?;
    if let Some(new)=next {
        required(new!="initial" && !rows.iter().any(|(_,v,_)|v==new),"REUSED_REVISION")?;
    }
    let origin=vt05::initial(db,company).await?;
    let first=origin.as_deref().unwrap_or("initial");
    required(!enroll || first==current,"CUSTODY_HISTORY")?;
    let argon=Argon2::default();
    for (i,(ordinal,revision,encoded)) in rows.iter().enumerate() {
        required(*ordinal==i as i64+1 && (i==0)==(revision==first) && (i==0 || revision!="initial"),"CUSTODY_HISTORY")?;
        let phc=argon2::PasswordHash::new(encoded).map_err(|_|"CUSTODY_HISTORY")?;
        required(phc.algorithm.as_str()=="argon2id","CUSTODY_HISTORY")?;
        let same=match argon.verify_password(password.as_bytes(),&phc) {
            Ok(())=>true,Err(Error::Password)=>false,_=>return Err("CUSTODY_HISTORY".into())
        };
        if next.is_none() && revision==current {required(same,"CREDENTIAL_MISMATCH")?}
        else {required(!same,"REUSED_CREDENTIAL")?}
    }
    if enroll || next.is_some() {
        let salt=SaltString::generate(&mut rand::rngs::OsRng);
        let encoded=argon.hash_password(password.as_bytes(),&salt).map_err(|_|"CUSTODY_HISTORY")?.to_string();
        sqlx::query("INSERT INTO rf01_maintenance.versions(company,ordinal,revision,verifier) VALUES($1,$2,$3,$4)")
            .bind(company).bind(n+1).bind(next.unwrap_or(current)).bind(encoded).execute(db).await.map_err(db_error)?;
    }
    Ok(())
}

async fn enroll(pool:&PgPool, target:Target, input:&Value) -> R<()> {
    let company=target.company;
    let issuer=&input["issuer"];
    let granted=scopes(input)?;
    required(input["sequence"]==1 && field(input,"branchCode")?!="000"
        && field(input,"terminalCode")?!="00000","POINT")?;
    let now=chrono::Utc::now();
    let verified=chrono::DateTime::parse_from_rfc3339(field(input,"verifiedAt")?).map_err(|_|"VERIFICATION")?;
    required(verified<=now && verified>=now-chrono::Duration::days(30),"VERIFICATION")?;
    required(matches!(field(issuer,"identificationType")?,"FISICA"|"01"),"IDENTITY")?;
    for name in ["legalName","codigoActividad","proveedorSistemas","provincia","canton","distrito","otrasSenas","email"] {
        field(issuer,name)?;
    }
    let password=material(&reference(company,"initial")?,field(issuer,"identificationNumber")?)?;
    let prefix=field(input,"apiKeyPrefix")?;
    let encoded=field(input,"apiKeyHash")?;
    let phc=argon2::PasswordHash::new(encoded).map_err(|_|"M2M_FORMAT")?;
    required(prefix.len()==12 && prefix.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase())
        && encoded.starts_with("$argon2id$v=19$") && phc.salt.is_some() && phc.hash.is_some(),"M2M_FORMAT")?;
    let empty:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM tenants) AND NOT EXISTS(SELECT FROM companies)
        AND NOT EXISTS(SELECT FROM api_keys) AND NOT EXISTS(SELECT FROM fiscal_documents)")
        .fetch_one(pool).await.map_err(db_error)?;
    required(empty,"NOT_EMPTY")?;
    let tenant=Uuid::new_v4();
    emission::migrate(pool).await.map_err(|_|"MIGRATION")?;
    seed(pool,input,tenant,company).await?;
    let mut tx=pool.begin().await.map_err(db_error)?;
    history(&mut tx,company,"initial",None,&password,true).await?;
    signing::activate_in(&mut tx,tenant,target,field(input,"fingerprint")?).await.map_err(denied)?;
    sqlx::query(r#"INSERT INTO fiscal_sequences(id,tenant_id,company_id,environment,branch_code,terminal_code,document_type,next_value,updated_at)
        SELECT gen_random_uuid(),tenant_id,company_id,environment,branch_code,terminal_code,k::"FiscalDocumentType",1,now()
        FROM fiscal_sequences CROSS JOIN unnest(ARRAY['CREDIT_NOTE','DEBIT_NOTE','TICKET']) types(k)
        WHERE company_id=$1 AND document_type='INVOICE' AND environment='SANDBOX'"#)
        .bind(company).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("SELECT provision_receiver_sequences()").execute(&mut *tx).await.map_err(db_error)?;
    ready(&mut tx,company,tenant).await?;
    // The M2M assignment is the last write. A partial setup remains inaccessible.
    let key=Uuid::new_v4();
    sqlx::query("INSERT INTO api_keys(id,tenant_id,name,environment,key_prefix,key_hash,scopes,updated_at)
        VALUES($1,$2,'RF01 SANDBOX','TEST',$3,$4,$5,now())")
        .bind(key).bind(tenant).bind(prefix).bind(encoded).bind(&granted).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO api_key_companies(api_key_id,company_id) VALUES($1,$2)")
        .bind(key).bind(company).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    step("ENROLLED");
    Ok(())
}

async fn ready(db:&mut sqlx::PgConnection,company:Uuid,tenant:Uuid)->R<()> {
    let adopted=vt05::initial(db,company).await?.is_some();
    for ty in ["INVOICE","TICKET","CREDIT_NOTE","DEBIT_NOTE","RECEIVER_ACCEPT","RECEIVER_PARTIAL","RECEIVER_REJECT"] {
        if adopted && ty.starts_with("RECEIVER_") {continue}
        let table=if ty.starts_with("RECEIVER_"){"receiver_sequences"}else{"fiscal_sequences"};
        let sql=include_str!("../src/access/readiness.sql").replace("{sequence_table}",table);
        let blockers:Vec<String>=sqlx::query_scalar(&sql).bind(company).bind(tenant).bind("SANDBOX").bind(ty)
            .fetch_one(&mut *db).await.map_err(db_error)?;
        if let Some(code)=blockers.first() {return Err(safe(code))}
    }
    Ok(())
}

async fn maintain(pool:&PgPool, target:Target, mode:&str, input:&Value) -> R<()> {
    let company=target.company;
    let mut tx=pool.begin().await.map_err(db_error)?;
    // With writers frozen, fence competing admissions and refuse any pending
    // or unconfirmed operation. Never migrate or reassign an in-flight order.
    sqlx::query("LOCK TABLE fiscal_jobs, fiscal_submissions, fiscal_documents, receiver_messages IN SHARE MODE NOWAIT")
        .execute(&mut *tx).await.map_err(db_error)?;
    let idle:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM fiscal_jobs WHERE result IS NULL OR result='REVIEW')
        AND NOT EXISTS(SELECT FROM fiscal_documents WHERE status::text NOT IN ('ACCEPTED','REJECTED','SUPERSEDED'))
        AND NOT EXISTS(SELECT FROM receiver_messages WHERE hacienda_status NOT IN ('ACCEPTED','REJECTED'))
        AND NOT EXISTS(SELECT FROM fiscal_submissions WHERE status::text NOT IN ('ACCEPTED','REJECTED'))")
        .fetch_one(&mut *tx).await.map_err(db_error)?;
    required(idle,"PENDING")?;
    let (tenant,identity,current,active):(Uuid,String,String,String)=sqlx::query_as(
        "SELECT c.tenant_id,c.identification_number,h.secret_reference,s.fingerprint_sha256 FROM companies c
         JOIN hacienda_connections h ON h.company_id=c.id AND h.tenant_id=c.tenant_id AND h.environment='SANDBOX' AND h.status='CONNECTED'
         JOIN fiscal_signing_certificates s ON s.company_id=c.id AND s.tenant_id=c.tenant_id AND s.environment='SANDBOX'
           AND s.status='ACTIVE' AND s.replaced_by_id IS NULL
         WHERE c.id=$1 AND c.status='ACTIVE' AND NOT EXISTS(SELECT FROM companies WHERE id<>$1)
         FOR UPDATE OF c,h,s").bind(company).fetch_one(&mut *tx).await.map_err(db_error)?;
    required(current==reference(company,field(input,"revision")?)?,"STALE_CREDENTIAL")?;
    required(field(input,"fingerprint")?==active,"STALE_CERTIFICATE")?;
    // Verify metadata of the retired pair, resolve only the resulting pair.
    let next=if matches!(mode,"--rotate-credential"|"--rotate-both"|"--adopt-vt05") {Some(field(input,"nextRevision")?)}else{None};
    let changed=reference(company,next.unwrap_or(field(input,"revision")?))?;
    if let Some(version)=next {
        // Reject a retired reference by metadata before attempting any lookup.
        required(version!="initial" && changed!=current,"REUSED_REVISION")?;
        let seen:bool=sqlx::query_scalar("SELECT EXISTS (SELECT FROM audit_logs WHERE company_id=$1
                AND tenant_id=$2 AND action='fiscal-credential.rotated' AND resource=$3)")
            .bind(company).bind(tenant).bind(version).fetch_one(&mut *tx).await.map_err(db_error)?;
        required(!seen,"REUSED_REVISION")?;
    }
    let fp=if matches!(mode,"--rotate-certificate"|"--rotate-both"|"--adopt-vt05") {
        let fresh=field(input,"nextFingerprint")?;
        let seen:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM fiscal_signing_certificates WHERE tenant_id=$1
            AND company_id=$2 AND environment='SANDBOX' AND fingerprint_sha256=$3)")
            .bind(tenant).bind(company).bind(fresh).fetch_one(&mut *tx).await.map_err(db_error)?;
        required(!seen,"REUSED_CERTIFICATE")?;
        fresh
    } else { &active };
    let adopting=mode=="--adopt-vt05";
    if adopting {
        vt05::adopt(&mut tx,company,tenant,input,next.ok_or("VT05_INPUT")?).await?;
    }
    let password=material(&changed,&identity)?;
    if adopting {
        history(&mut tx,company,next.ok_or("VT05_INPUT")?,None,&password,true).await?;
    } else {
        history(&mut tx,company,field(input,"revision")?,next,&password,false).await?;
    }
    if let Some(next)=next {
        let rows=sqlx::query("UPDATE hacienda_connections SET secret_reference=$1,updated_at=clock_timestamp(),
              last_successful_auth_at=NULL,last_validated_at=NULL,last_validation_error_code=NULL
            WHERE company_id=$2 AND tenant_id=$3 AND environment='SANDBOX' AND secret_reference=$4
            AND NOT EXISTS (SELECT FROM audit_logs WHERE company_id=$2 AND tenant_id=$3
              AND action='fiscal-credential.rotated' AND resource=$5)")
            .bind(&changed).bind(company).bind(tenant).bind(&current).bind(next)
            .execute(&mut *tx).await.map_err(db_error)?;
        required(rows.rows_affected()==1,"REUSED_REVISION")?;
        if !adopting {
        sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,actor,action,resource,event_class)
            VALUES(gen_random_uuid(),$1,$2,'fiscal-setup','fiscal-credential.rotated',$3,'FISCAL_AUDIT')")
            .bind(tenant).bind(company).bind(next).execute(&mut *tx).await.map_err(db_error)?;
        }
    }
    let cert=signing::activate_in(&mut tx,tenant,target,fp).await.map_err(denied)?;
    let base=format!("fiscal-certs/{company}/sandbox");
    let pair:bool=sqlx::query_scalar("SELECT count(*)=1 AND bool_and(s.id=$3 AND s.fingerprint_sha256=$4
        AND s.certificate_secret_reference=$5 AND s.password_secret_reference=$6 AND s.replaced_by_id IS NULL
        AND h.secret_reference=$7 AND s.active_from<=timezone('UTC',clock_timestamp()))
        FROM fiscal_signing_certificates s JOIN hacienda_connections h ON h.company_id=s.company_id AND h.tenant_id=s.tenant_id
         AND h.environment=s.environment AND h.status='CONNECTED' WHERE s.tenant_id=$1 AND s.company_id=$2
         AND s.environment='SANDBOX' AND s.status='ACTIVE'")
        .bind(tenant).bind(company).bind(cert).bind(fp).bind(format!("{base}/cert-{fp}")).bind(format!("{base}/pin-{fp}"))
        .bind(changed).fetch_one(&mut *tx).await.map_err(db_error)?;
    required(pair,"PAIR_MISMATCH")?;
    ready(&mut tx,company,tenant).await?;
    tx.commit().await.map_err(db_error)?;
    step("SANDBOX_CONFIGURATION_READY");
    Ok(())
}

async fn execute(mode:&str, input:Value, company:Uuid) -> R<()> {
    let target=Target{company,environment:Environment::Sandbox};
    let (db,user)=if cfg!(feature="lab") { ("vt06","vt06") } else { ("rf01_sandbox","rf01_setup") };
    let options=PgConnectOptions::new().socket("/var/run/postgresql").username(user).database(db);
    let pool=PgPoolOptions::new().max_connections(3).connect_with(options).await.map_err(db_error)?;
    let mut lease=pool.acquire().await.map_err(db_error)?;
    let lock:bool=sqlx::query_scalar("SELECT current_database()=$1 AND current_user=$2 AND inet_server_addr() IS NULL
        AND NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) AND pg_try_advisory_lock(56006)")
        .bind(db).bind(user).fetch_one(&mut *lease).await.map_err(db_error)?;
    required(lock,"SETUP_SCOPE")?;
    if mode=="--enroll" {enroll(&pool,target,&input).await} else {maintain(&pool,target,mode,&input).await}
}

fn run() -> R<()> {
    let args:Vec<_>=env::args().skip(1).collect();
    required(args.len()==1 && matches!(args[0].as_str(),"--enroll"|"--check"|"--rotate-credential"|"--rotate-certificate"|"--rotate-both"|"--adopt-vt05"),"MODE")?;
    required(args[0]!="--adopt-vt05" || !cfg!(feature="lab"),"MODE")?;
    required(env::var("BILLING_SETUP_FROZEN").as_deref()==Ok("true") &&
        env::var("NODE_ENV").as_deref()==Ok(if cfg!(feature="lab"){"test"}else{"maintenance"}) &&
        ["BILLING_TRANSPORT","BILLING_PROCESS","BILLING_STAG_ORDER_IDEMPOTENCY","BILLING_STAG_AUTHORIZATION",
         "USE_REAL_HACIENDA","EMAIL_USE_REAL","DATABASE_URL"].iter().all(|k|env::var_os(k).is_none()),"NOT_FROZEN")?;
    let company=Uuid::parse_str(&env::var("BILLING_SETUP_COMPANY").map_err(|_|"COMPANY")?).map_err(|_|"COMPANY")?;
    required(!company.is_nil(),"COMPANY")?;
    let input:Value=serde_json::from_reader(std::io::stdin().take(65536)).map_err(|_|"INPUT")?;
    required(input.as_object().ok_or("INPUT")?.keys().all(|name|matches!(name.as_str(),
        "fingerprint"|"revision"|"nextFingerprint"|"nextRevision"|"families"|"issuer"|"verifiedAt"|
        "apiKeyHash"|"apiKeyPrefix"|"sequence"|"branchCode"|"terminalCode")),"INPUT")?;
    resources()?;
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_|"RUNTIME")?
        .block_on(execute(&args[0],input,company))
}

fn main() {
    std::panic::set_hook(Box::new(|_|{}));
    if let Err(code)=run() {eprintln!("{}",safe(&code));std::process::exit(1)}
}
