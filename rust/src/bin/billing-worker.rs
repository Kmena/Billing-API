use billing_read::emission::delivery;
use std::env;

#[tokio::main]
async fn main() -> Result<(), &'static str> {
    let mut args = env::args_os().skip(1);
    if let Some(flag) = args.next() {
        if flag != "--preflight-read-only" || args.next().is_some() {
            return Err("Invalid worker arguments");
        }
        #[cfg(feature = "lab")]
        return Err("Native worker required");
        #[cfg(not(feature = "lab"))]
        return delivery::preflight_read_only().await.map_err(|_| "Preflight blocked");
    }
    if ["BILLING_PREFLIGHT_SIGNED_SHA256", "BILLING_PREFLIGHT_RESPONSE_SHA256"]
        .iter().any(|k| env::var_os(k).is_some()) {
        return Err("Explicit preflight mode required");
    }
    if !delivery::enabled() {
        return Err("Explicit fiscal transport required");
    }
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&env::var("DATABASE_URL").map_err(|_| "Database required")?)
        .await
        .map_err(|_| "Database unavailable")?;
    delivery::run(pool)
        .await
        .map_err(|_| "Worker configuration invalid")
}
