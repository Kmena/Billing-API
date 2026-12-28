//! VT02 standalone offline driver. Compiled as a disposable example of billing-read.
//! No TCP listener, worker, submit route invocation or Hacienda client.
use axum::{body::{Body, to_bytes},http::Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use billing_read::{access::{Environment,Target,Denied}, emission::{self,signing,xml::{self,Kind}}};
use serde_json::{Value,json};
use sha2::{Sha256,Digest};
use sqlx::{PgPool,postgres::{PgConnectOptions,PgPoolOptions}};
use std::{fs,io::{Read,Write},process::ExitCode};
use tower::ServiceExt;
use uuid::Uuid;
#[allow(dead_code)]
#[path="../tests/common/mod.rs"]
mod common;

type R<T>=Result<T,String>;
fn safe(s:&str)->String {
    if !s.is_empty() && s.len()<80 && s.bytes().all(|b| b.is_ascii_uppercase()||b==b'_'||b.is_ascii_digit()) {
        s.to_owned()
    } else {"FAILED".into()}
}
fn denied(d:Denied)->String {safe(&d.code)}
fn db_error(e:sqlx::Error)->String {
    match e.as_database_error().and_then(|d|d.code()){
        Some(c)=>safe(&format!("SQL_{c}")),
        None=>"DATABASE".into()
    }
}
fn field<'a>(j:&'a Value,k:&str)->R<&'a str>{
    j[k].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(||"INPUT".into())
}
fn hash(x:&[u8])->String{format!("{:x}",Sha256::digest(x))}
fn step(s:&'static str){println!("{s}");}

async fn seed(db:&PgPool,input:&Value,tenant:Uuid,company:Uuid)->R<()>{
    let issuer=&input["issuer"];
    let at=field(input,"verifiedAt")?;
    let sequence=input["sequence"].as_i64().filter(|v|(1..=9999999999).contains(v)).ok_or("SEQUENCE")?;
    let branch=field(input,"branchCode")?;
    let terminal=field(input,"terminalCode")?;
    if branch.len()!=3||terminal.len()!=5||![branch,terminal].iter().all(|s|s.bytes().all(|b|b.is_ascii_digit())){
        return Err("POINT".into())
    }
    let ty=match field(issuer,"identificationType")?{
        "01"|"FISICA"=>"FISICA","02"|"JURIDICA"=>"JURIDICA","03"|"DIMEX"=>"DIMEX","04"|"NITE"=>"NITE",_=>return Err("ISSUER_TYPE".into())
    };
    let mut tx=db.begin().await.map_err(db_error)?;
    sqlx::query("INSERT INTO tenants(id,name,slug) VALUES($1,'VT02','vt02')")
        .bind(tenant).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query(r#"INSERT INTO companies(id,tenant_id,legal_name,trade_name,identification_type,
       identification_number,hacienda_verification_status,hacienda_verified_at,hacienda_tax_situation)
       VALUES($1,$2,$3::jsonb->>'legalName',$3->>'tradeName',$4::text::"IdentificationType",
       $3->>'identificationNumber','VERIFIED',$5::text::timestamptz,'Inscrito')"#)
        .bind(company).bind(tenant).bind(issuer).bind(ty).bind(at)
        .execute(&mut *tx).await.map_err(db_error)?;
    let activity=Uuid::new_v4();
    sqlx::query("INSERT INTO company_economic_activities(id,tenant_id,company_id,code,description,
        hacienda_status,verified_at,last_seen_at,verification_source,updated_at)
        VALUES($1,$2,$3,$4,'VT02','A',$5::text::timestamptz,$5::text::timestamptz,'HACIENDA_FE_AE',now())")
        .bind(activity).bind(tenant).bind(company).bind(field(issuer,"codigoActividad")?).bind(at)
        .execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO company_fiscal_profiles(id,tenant_id,company_id,economic_activity_code,
       proveedor_sistemas,province,canton,district,barrio,otras_senas,email,default_economic_activity_id,updated_at)
       VALUES(gen_random_uuid(),$1,$2,$3::jsonb->>'codigoActividad',$3->>'proveedorSistemas',
       $3->>'provincia',$3->>'canton',$3->>'distrito',$3->>'barrio',$3->>'otrasSenas',$3->>'email',$4,now())")
        .bind(tenant).bind(company).bind(issuer).bind(activity).execute(&mut *tx).await.map_err(db_error)?;
    // Local prerequisite only, deliberately synthetic and unusable outside VT02.
    sqlx::query("INSERT INTO hacienda_connections(id,tenant_id,company_id,environment,status,secret_reference)
        VALUES(gen_random_uuid(),$1,$2,'SANDBOX','CONNECTED',$3)")
        .bind(tenant).bind(company).bind(format!("hacienda-conn/{company}/SANDBOX"))
        .execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO fiscal_issuance_points(id,tenant_id,company_id,environment,branch_code,terminal_code,is_default,updated_at)
        VALUES(gen_random_uuid(),$1,$2,'SANDBOX',$3,$4,true,now())")
        .bind(tenant).bind(company).bind(branch).bind(terminal).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO fiscal_sequences(id,tenant_id,company_id,environment,branch_code,terminal_code,document_type,next_value,updated_at)
        VALUES(gen_random_uuid(),$1,$2,'SANDBOX',$3,$4,'INVOICE',$5,now())")
        .bind(tenant).bind(company).bind(branch).bind(terminal).bind(sequence).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(())
}

async fn pool()->R<PgPool>{
    PgPoolOptions::new().max_connections(3).connect_with(PgConnectOptions::new()
        .socket("/socket").username("postgres").database("vt02"))
        .await.map_err(db_error)
}
async fn run(input:Value,fp:String,company:Uuid)->R<()> {
    let tenant=Uuid::new_v4();
    let target=Target{company,environment:Environment::Sandbox};
    let db=pool().await?;
    let fresh:bool=sqlx::query_scalar("SELECT current_database()='vt02' AND inet_client_addr() IS NULL AND NOT EXISTS(SELECT FROM tenants)")
        .fetch_one(&db).await.map_err(db_error)?;
    if !fresh{return Err("NOT_FRESH".into())}
    step("MIGRATIONS");
    emission::migrate(&db).await.map_err(|_|"MIGRATIONS_ERROR")?;
    step("PROFILE");
    seed(&db,&input,tenant,company).await?;
    let app=common::app(&db,&tenant.to_string(),company,"TEST",&["invoices:read","invoices:write"]).await;
    step("CERTIFICATE");
    let certificate=signing::activate(&db,tenant,target,&fp).await.map_err(denied)?;
    step("CREATE");
    let mut request=Request::post(format!("/api/v1/companies/{company}/fiscal-documents/SANDBOX/invoices"))
        .header("Content-Type","application/json").header("Idempotency-Key",Uuid::new_v4().to_string())
        .body(Body::from(input["invoice"].to_string())).map_err(|_|"REQUEST")?;
    request.headers_mut().extend(app.headers.clone());
    let response=emission::router(db.clone()).oneshot(request).await.map_err(|_|"ROUTER")?;
    let status=response.status().as_u16();
    let doc:Value=serde_json::from_slice(&to_bytes(response.into_body(),1024*1024).await.map_err(|_|"BODY")?).map_err(|_|"RENDER")?;
    if status!=201 {
        let error=&doc["error"];
        if let Some(reason)=error["readiness"]["reasonCodes"][0].as_str(){return Err(safe(reason))}
        return Err(safe(error["code"].as_str().unwrap_or("CREATION")))
    }
    let id=Uuid::parse_str(field(&doc,"id")?).map_err(|_|"ID")?;
    step("UNSIGNED");
    let original=xml::prepare(&db,&app.headers,target,Kind::Invoice,id).await.map_err(denied)?;
    step("SIGN");
    let signed=signing::sign(&db,&app.headers,target,Kind::Invoice,id).await.map_err(denied)?;
    step("RECOVERY");
    db.close().await;
    let reopened=pool().await?;
    let (state,uk,uh,sk,sh,cert):(String,String,String,String,String,Uuid)=sqlx::query_as(
       "SELECT d.status::text,x.unsigned_xml_storage_key,x.unsigned_xml_sha256,
        x.signed_xml_storage_key,x.signed_xml_sha256,x.signing_certificate_id
        FROM fiscal_documents d JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=d.id
        JOIN fiscal_artifacts a ON a.fiscal_document_id=d.id AND a.type='SIGNED_XML' AND a.storage_key=x.signed_xml_storage_key
        AND a.sha256=x.signed_xml_sha256 AND a.superseded_at IS NULL
        WHERE d.id=$1 AND d.company_id=$2 AND d.tenant_id=$3 AND d.environment='SANDBOX' AND d.type='INVOICE'
        AND d.clave=$4 AND x.xsd_validation_status='VALID' AND x.signature_verified_at IS NOT NULL
        AND NOT EXISTS(SELECT FROM fiscal_submissions) AND (SELECT count(*) FROM fiscal_documents)=1")
        .bind(id).bind(company).bind(tenant).bind(field(&doc,"clave")?).fetch_one(&reopened).await.map_err(db_error)?;
    let stored=|key:&str| -> R<Vec<u8>>{
        if key.contains('/')||key.contains(".."){return Err("STORAGE_PATH".into())}
        fs::read(format!("/tmp/store/{key}")).map_err(|_|"STORAGE".into())
    };
    let a=stored(&uk)?;
    let b=stored(&sk)?;
    if state!="READY_TO_SUBMIT" || cert!=certificate || signed.certificate!=cert || a!=original.as_str().as_bytes()
        || b!=signed.bytes || sh!=signed.digest || hash(&a)!=uh||hash(&b)!=sh {
        return Err("RECOVERY_MISMATCH".into())
    }
    let result=json!({"unsigned":original.as_str(),"signed":std::str::from_utf8(&b).map_err(|_|"UTF8")?,
        "signedSha256":sh,"unsignedSha256":uh,"document":doc,"status":state});
    // Only tmpfs, mode 0600. The isolated coordinator archives authenticated ciphertext.
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600)
        .open("/tmp/result.json").and_then(|mut f|f.write_all(result.to_string().as_bytes())).map_err(|_|"RESULT")?;
    step("PERSISTED");
    Ok(())
}

fn execute()->R<()>{
    let data:Value=serde_json::from_reader(std::io::stdin().take(2000000)).map_err(|_|"INPUT")?;
    let company=Uuid::new_v4();
    let p12=field(&data,"p12")?;
    let fp=hash(&STANDARD.decode(p12).map_err(|_|"P12_ENCODING")?);
    let pin=field(&data,"pin")?;
    if pin.contains('\0'){return Err("PIN".into())}
    // EnvironmentSecrets reads process-local references. Set before any runtime or threads.
    // No actual material appears in docker arguments, image, logs or startup environment.
    unsafe{
        std::env::set_var(format!("fiscal-certs/{company}/sandbox/cert-{fp}"),json!({"pkcs12Base64":p12}).to_string());
        std::env::set_var(format!("fiscal-certs/{company}/sandbox/pin-{fp}"),pin);
        std::env::set_var(format!("hacienda-conn/{company}/SANDBOX"),r#"{"username":"offline","password":"offline"}"#);
        std::env::set_var("LOCAL_STORAGE_PATH","/tmp/store");
    }
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_|"RUNTIME")?
        .block_on(run(data,fp,company))
}
fn main()->ExitCode{
    std::panic::set_hook(Box::new(|_|{}));
    match execute(){Ok(())=>ExitCode::SUCCESS, Err(e)=>{step("FAIL");println!("{}",safe(&e));ExitCode::FAILURE}}
}
