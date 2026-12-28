//! One-time enrollment into a dedicated, empty SANDBOX database.
//! No HTTP client, invoice route, dispatcher, job, callback or export.
use base64::{Engine, engine::general_purpose::STANDARD};
use billing_read::{
    access::{Denied, Environment, Target},
    emission::{self, signing},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::{PgConnectOptions, PgPoolOptions}};
use std::{env, io::Read};
use uuid::Uuid;

include!(concat!(env!("OUT_DIR"), "/vt05_issuer.rs"));

fn matches_stag(user: &str, identity: &str) -> bool {
    let lower = user.to_ascii_lowercase();
    let Some(local) = lower.strip_suffix("@stag.comprobanteselectronicos.go.cr")
        .and_then(|s| s.strip_prefix("cpf")) else { return false };
    let number = local.replace('-', "");
    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
        && identity.len() == 9 && identity.bytes().all(|b| b.is_ascii_digit())
        && !identity.starts_with('0') && number.trim_start_matches('0') == identity
}

fn validate(input: &Value) -> R<()> {
    if input.as_object().ok_or("INPUT")?.keys().any(|k| !matches!(k.as_str(),
        "issuer" | "verifiedAt" | "branchCode" | "terminalCode" | "sequence" | "p12" |
        "pin" | "username" | "password" | "apiKeyPrefix" | "apiKeyHash")) {
        return Err("UNEXPECTED_INPUT".into());
    }
    let issuer = &input["issuer"];
    let id = field(issuer, "identificationNumber")?;
    if !matches!(field(issuer, "identificationType")?, "FISICA" | "01")
        || !matches_stag(field(input, "username")?, id) {
        return Err("SANDBOX_IDENTITY".into());
    }
    for name in ["legalName", "proveedorSistemas", "codigoActividad", "provincia", "canton",
                 "distrito", "otrasSenas", "email"] {
        field(issuer, name)?;
    }
    if input["sequence"].as_u64() != Some(1)
        || field(input, "branchCode")? == "000" || field(input, "terminalCode")? == "00000" {
        return Err("POINT_OR_SEQUENCE".into());
    }
    let at = chrono::DateTime::parse_from_rfc3339(field(input, "verifiedAt")?)
        .map_err(|_| "VERIFICATION_DATE")?;
    if at > chrono::Utc::now() { return Err("VERIFICATION_DATE".into()); }
    for name in ["username", "password", "pin"] {
        let v = field(input, name)?;
        if v.len() > 4096 || v.chars().any(char::is_control) { return Err("CREDENTIAL".into()); }
    }
    let prefix = field(input, "apiKeyPrefix")?;
    let hash = field(input, "apiKeyHash")?;
    let parsed = argon2::PasswordHash::new(hash).map_err(|_| "M2M_FORMAT")?;
    if prefix.len() != 12 || !prefix.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || !hash.starts_with("$argon2id$v=19$") || parsed.salt.is_none() || parsed.hash.is_none() {
        return Err("M2M_FORMAT".into());
    }
    Ok(())
}

fn target() -> R<PgConnectOptions> {
    let url = env::var("DATABASE_URL").map_err(|_| "DATABASE")?;
    let options = url.parse::<PgConnectOptions>().map_err(|_| "DATABASE")?;
    if options.get_host() != "db" || options.get_port() != 5432
        || options.get_username() != "vt05" || options.get_database() != Some("vt05")
        || options.get_socket().is_some() || url.contains(['?', '#']) {
        return Err("DATABASE_SCOPE".into());
    }
    Ok(options)
}

async fn provision(input: Value, company: Uuid, fp: String) -> R<()> {
    let pool = PgPoolOptions::new().max_connections(3).connect_with(target()?).await.map_err(db_error)?;
    let mut lock = pool.acquire().await.map_err(db_error)?;
    let fresh: bool = sqlx::query_scalar("SELECT current_database()='vt05' AND current_user='vt05'
        AND inet_server_port()=5432 AND pg_try_advisory_lock(56005)
        AND NOT EXISTS (SELECT FROM tenants) AND NOT EXISTS (SELECT FROM companies)
        AND NOT EXISTS (SELECT FROM api_keys) AND NOT EXISTS (SELECT FROM fiscal_documents)
        AND NOT EXISTS (SELECT FROM fiscal_submissions)")
        .fetch_one(&mut *lock).await.map_err(db_error)?;
    if !fresh { return Err("NOT_FRESH".into()); }
    emission::migrate(&pool).await.map_err(|_| "MIGRATIONS_ERROR")?;
    let tenant = Uuid::new_v4();
    seed(&pool, &input, tenant, company).await?;
    let target = Target { company, environment: Environment::Sandbox };
    signing::activate(&pool, tenant, target, &fp).await.map_err(denied)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let key = Uuid::new_v4();
    sqlx::query("INSERT INTO api_keys(id,tenant_id,name,environment,key_prefix,key_hash,scopes,updated_at)
        VALUES($1,$2,'VT05 Afiliaciones','TEST',$3,$4,ARRAY['invoices:read','invoices:write'],now())")
        .bind(key).bind(tenant).bind(field(&input, "apiKeyPrefix")?).bind(field(&input, "apiKeyHash")?)
        .execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO api_key_companies(api_key_id,company_id) VALUES($1,$2)")
        .bind(key).bind(company).execute(&mut *tx).await.map_err(db_error)?;
    let intact: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM fiscal_documents)
        AND NOT EXISTS(SELECT FROM fiscal_submissions) AND NOT EXISTS(SELECT FROM fiscal_jobs)
        AND NOT EXISTS(SELECT FROM fiscal_attempts)
        AND (SELECT count(*)=1 FROM fiscal_sequences WHERE company_id=$1 AND environment='SANDBOX'
            AND document_type='INVOICE' AND next_value=1)
        AND (SELECT count(*)=1 FROM fiscal_signing_certificates WHERE company_id=$1
            AND environment='SANDBOX' AND status='ACTIVE' AND fingerprint_sha256=$2)")
        .bind(company).bind(&fp).fetch_one(&mut *tx).await.map_err(db_error)?;
    if !intact { return Err("PROVISION_CHECK".into()); }
    tx.commit().await.map_err(db_error)?;
    step("SANDBOX_PROVISIONED");
    step("ZERO_DOCUMENTS_AND_JOBS");
    Ok(())
}

fn execute() -> R<()> {
    if cfg!(feature = "lab") { return Err("INVALID_BUILD".into()); }
    let company = Uuid::parse_str(&env::var("BILLING_STAG_ALLOWED_COMPANY_ID")
        .map_err(|_| "COMPANY")?).map_err(|_| "COMPANY")?;
    if company.is_nil() { return Err("COMPANY".into()); }
    let input: Value = serde_json::from_reader(std::io::stdin().take(2_000_000)).map_err(|_| "INPUT")?;
    validate(&input)?;
    let p12 = field(&input, "p12")?;
    let fp = hash(&STANDARD.decode(p12).map_err(|_| "P12")?);
    let cert = json!({"pkcs12Base64":p12}).to_string();
    let connection = json!({"username": field(&input, "username")?, "password":field(&input, "password")?}).to_string();
    // Single-threaded bootstrap. The certificate helper clears its own environment.
    unsafe {
        env::set_var(format!("fiscal-certs/{company}/sandbox/cert-{fp}"), cert);
        env::set_var(format!("fiscal-certs/{company}/sandbox/pin-{fp}"), field(&input, "pin")?);
        env::set_var(format!("hacienda-conn/{company}/SANDBOX"), connection);
    }
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| "RUNTIME")?
        .block_on(provision(input, company, fp))
}
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    if let Err(reason) = execute() {
        eprintln!("{}", safe(&reason));
        std::process::exit(1);
    }
}
