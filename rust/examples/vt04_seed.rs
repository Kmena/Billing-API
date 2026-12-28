//! Synthetic VT04 fixture. Compiled only for --features lab; no fiscal order.
use base64::{Engine,engine::general_purpose::STANDARD};
use billing_read::{access::{Denied,Environment,Target},emission::{self,signing}};
use serde_json::{Value,json};
use sha2::{Sha256,Digest};
use sqlx::PgPool;
use std::{env,fs,io::{Read,Write},os::unix::fs::OpenOptionsExt};
use uuid::Uuid;
#[allow(dead_code)]
#[path="../tests/common/mod.rs"]
mod common;
include!(concat!(env!("OUT_DIR"),"/lab_seed.rs"));

async fn prepare(input:Value,company:Uuid,secrets:Value,fp:String)->R<()>{
    let pool=PgPool::connect(&env::var("DATABASE_URL").map_err(|_|"DATABASE")?).await.map_err(db_error)?;
    let fresh:bool=sqlx::query_scalar("SELECT current_database() IN ('vt04','vt06') AND NOT EXISTS(SELECT FROM tenants)")
        .fetch_one(&pool).await.map_err(db_error)?;
    if !fresh{return Err("NOT_FRESH".into())}
    step("MIGRATIONS");
    emission::migrate(&pool).await.map_err(|_|"MIGRATIONS_ERROR")?;
    let tenant=Uuid::new_v4();
    seed(&pool,&input,tenant,company).await?;
    let prefix=field(&input,"apiKeyPrefix")?;
    let hash=field(&input,"apiKeyHash")?;
    if prefix.len()!=12 || !prefix.bytes().all(|b|b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || !hash.starts_with("$argon2id$v=19$") || argon2::PasswordHash::new(hash).is_err(){
        return Err("M2M_FORMAT".into())
    }
    let vt06:bool=sqlx::query_scalar("SELECT current_database()='vt06' AND current_user='vt06'")
        .fetch_one(&pool).await.map_err(db_error)?;
    let mut scopes=vec!["invoices:read","invoices:write"];
    if vt06 {
        sqlx::query(r#"INSERT INTO fiscal_sequences(id,tenant_id,company_id,environment,branch_code,terminal_code,document_type,next_value,updated_at)
            SELECT gen_random_uuid(),tenant_id,company_id,environment,branch_code,terminal_code,k::"FiscalDocumentType",next_value,now()
            FROM fiscal_sequences CROSS JOIN unnest(ARRAY['CREDIT_NOTE','DEBIT_NOTE','TICKET']) types(k)
            WHERE company_id=$1 AND document_type='INVOICE'"#).bind(company).execute(&pool).await.map_err(db_error)?;
        sqlx::query("SELECT provision_receiver_sequences()").execute(&pool).await.map_err(db_error)?;
        scopes.extend(["credit-notes:read","credit-notes:write","debit-notes:read","debit-notes:write",
            "tickets:read","tickets:write","receiver-messages:read","receiver-messages:write"]);
    }
    common::provision(&pool,&tenant.to_string(),company,"TEST",&scopes,
        Uuid::new_v4(),prefix,hash).await;
    signing::activate(&pool,tenant,Target{company,environment:Environment::Sandbox},&fp).await.map_err(denied)?;
    let result=json!({"tenantId":tenant.to_string(),"companyId":company.to_string(),"env":secrets});
    let mut file=fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open("/exchange/app.tmp").map_err(|_|"EXCHANGE")?;
    file.write_all(result.to_string().as_bytes()).and_then(|_|file.sync_all()).map_err(|_|"EXCHANGE")?;
    fs::hard_link("/exchange/app.tmp","/exchange/app.json").map_err(|_|"EXCHANGE")?;
    fs::remove_file("/exchange/app.tmp").map_err(|_|"EXCHANGE")?;
    step("SYNTHETIC_ISSUER_READY");
    Ok(())
}
fn execute()->R<()>{
    if !emission::delivery::simulation()||env::var("BILLING_TRANSPORT").as_deref()!=Ok("SIMULATOR_TLS"){
        return Err("LAB_ONLY".into())
    }
    let company=Uuid::parse_str(&env::var("BILLING_STAG_ALLOWED_COMPANY_ID").map_err(|_|"COMPANY")?).map_err(|_|"COMPANY")?;
    if std::env::args().skip(1).eq(["--migrate-only".to_owned()]) {
        return tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_|"RUNTIME")?
            .block_on(async {
                let pool=PgPool::connect(&env::var("DATABASE_URL").map_err(|_|"DATABASE")?).await.map_err(db_error)?;
                let eligible:bool=sqlx::query_scalar("SELECT current_database()='vt06' AND current_user='vt06' AND
                    EXISTS (SELECT FROM companies WHERE id=$1) AND NOT EXISTS (SELECT FROM companies WHERE id<>$1)")
                    .bind(company).fetch_one(&pool).await.map_err(db_error)?;
                if !eligible {return Err("NOT_VT06".into())}
                sqlx::migrate::Migrator::new(std::path::Path::new("migrations")).await.map_err(|_|"MIGRATIONS_ERROR")?
                    .run(&pool).await.map_err(|_|"MIGRATIONS_ERROR")?;
                step("VT06_MIGRATED");
                Ok(())
            });
    }
    if std::env::args().len()!=1 { return Err("INPUT".into()) }
    let input:Value=serde_json::from_reader(std::io::stdin().take(2_000_000)).map_err(|_|"INPUT")?;
    let p12=field(&input,"p12")?;
    let fp=hash(&STANDARD.decode(p12).map_err(|_|"P12")?);
    let references=json!({
      (format!("fiscal-certs/{company}/sandbox/cert-{fp}")):json!({"pkcs12Base64":p12}).to_string(),
      (format!("fiscal-certs/{company}/sandbox/pin-{fp}")):field(&input,"pin")?,
      (format!("hacienda-conn/{company}/SANDBOX")):json!({
         "username":field(&input,"username")?,"password":field(&input,"password")?
      }).to_string()
    });
    // No executor exists yet. Only synthetic process-local references.
    for (key,value) in references.as_object().unwrap(){
        unsafe{env::set_var(key,value.as_str().unwrap())};
    }
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_|"RUNTIME")?
        .block_on(prepare(input,company,references,fp))
}
fn main(){
    std::panic::set_hook(Box::new(|_|{}));
    if let Err(reason)=execute(){eprintln!("{}",safe(&reason));std::process::exit(1)}
}
