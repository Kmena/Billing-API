use billing_read::emission::delivery;
use std::env;

#[tokio::main]
async fn main() -> Result<(), &'static str> {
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
