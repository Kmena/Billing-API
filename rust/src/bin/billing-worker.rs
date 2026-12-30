use billing_read::runtime::{Entry, start};

#[tokio::main]
async fn main() -> Result<(), &'static str> {
    start(Entry::Worker).await
}
