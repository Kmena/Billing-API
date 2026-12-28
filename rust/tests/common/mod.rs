use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use axum::http::HeaderMap;

use sqlx::PgPool;
use uuid::Uuid;

pub const TENANT: &str = "11111111-0000-4000-a000-000000000001";
pub const FOREIGN: &str = "22222222-0000-4000-a000-000000000001";
pub const A: &str = "aaaaaaaa-0000-4000-a000-000000000001";
pub const B: &str = "bbbbbbbb-0000-4000-a000-000000000001";

pub struct App {
    pub id: Uuid,
    pub headers: HeaderMap,
}

pub async fn app(db: &PgPool, tenant: &str, company: Uuid, env: &str, scopes: &[&str]) -> App {
    let id = Uuid::new_v4();
    let prefix = id.simple().to_string()[..12].to_string();
    let raw = format!(
        "bk_{}_{prefix}_{}",
        env.to_lowercase(),
        Uuid::new_v4().simple()
    );
    let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes()).unwrap();
    let hash = Argon2::default()
        .hash_password(raw.as_bytes(), &salt)
        .unwrap()
        .to_string();
    provision(db,tenant,company,env,scopes,id,&prefix,&hash).await;
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", raw.parse().unwrap());
    headers.insert(
        "x-correlation-id",
        "private-marker-ignored".parse().unwrap(),
    );
    headers.insert("x-tenant-id", FOREIGN.parse().unwrap());
    App { id, headers }
}

pub async fn connect(max: u32) -> PgPool {
    let url = std::env::var("QX_TEST_DB").unwrap();
    let (_, database) = url
        .split_once("@Qx-Suite:5432/billing_p0_qx")
        .expect("Qx-Suite");
    let suffix = database.strip_suffix("_test").unwrap();
    assert!(suffix.len() == 12 && suffix.bytes().all(|c| c.is_ascii_hexdigit()));
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(max)
        .connect(&url)
        .await
        .expect("disposable DB");
    let safe: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM billing_test_safety.marker
        WHERE database_name=current_database() AND role_name=current_user AND expires_at > now()
        AND run_token_hash=encode(sha256(convert_to($1,'UTF8')),'hex'))",
    )
    .bind(std::env::var("QX_TEST_TOKEN").unwrap())
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(safe);
    db
}

/// Accept only an already hashed credential when the test client has sole custody.
#[allow(clippy::too_many_arguments)]
pub async fn provision(db:&PgPool,tenant:&str,company:Uuid,env:&str,scopes:&[&str],id:Uuid,prefix:&str,hash:&str){
    sqlx::query(
        "INSERT INTO api_keys (id,tenant_id,name,environment,key_prefix,key_hash,scopes,updated_at)
        VALUES ($1,$2,'Synthetic',$3::text::\"ApiKeyEnv\",$4,$5,$6,now())",
    )
    .bind(id)
    .bind(Uuid::parse_str(tenant).unwrap())
    .bind(env)
    .bind(prefix)
    .bind(hash)
    .bind(scopes)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO api_key_companies (api_key_id,company_id) VALUES ($1,$2)")
        .bind(id)
        .bind(company)
        .execute(db)
        .await
        .unwrap();
}
