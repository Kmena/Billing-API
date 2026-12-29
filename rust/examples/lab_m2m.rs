//! One synthetic key per installation. Only the verifier goes to the seed helper.
#[cfg(feature = "lab")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
    use rand::{RngCore, rngs::OsRng};
    use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt};

    if !billing_read::emission::delivery::simulation() {
        return Err("LAB_ONLY".into());
    }
    let mut entropy = [0u8; 38];
    OsRng.fill_bytes(&mut entropy);
    let hex: String = entropy.iter().map(|b| format!("{b:02x}")).collect();
    let (prefix, secret) = hex.split_at(12);
    let key = format!("bk_test_{prefix}_{secret}");
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(key.as_bytes(), &salt)
        .map_err(|_| "LAB_KEY_ERROR")?
        .to_string();
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open("/client/api-key")?;
    file.write_all(key.as_bytes())?;
    file.sync_all()?;
    println!("{}", serde_json::json!({"apiKeyPrefix": prefix, "apiKeyHash": hash}));
    Ok(())
}

#[cfg(not(feature = "lab"))]
fn main() {
    std::process::exit(1);
}
