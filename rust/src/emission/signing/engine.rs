use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

fn unavailable() -> Denied {
    Denied::new(503, "FISCAL_SIGNER_UNAVAILABLE")
}

async fn run(program: &str, args: &[&str], packet: &[u8], max: u64) -> Result<(i32, Vec<u8>)> {
    timeout(Duration::from_secs(15), async {
        let mut child = Command::new(program)
            .args(args)
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| unavailable())?;
        let mut input = child.stdin.take().ok_or_else(unavailable)?;
        input.write_all(packet).await.map_err(|_| unavailable())?;
        drop(input);
        let mut result = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(unavailable)?
            .take(max + 1)
            .read_to_end(&mut result)
            .await
            .map_err(|_| unavailable())?;
        if result.len() as u64 > max {
            return Err(unavailable());
        }
        Ok((
            child
                .wait()
                .await
                .map_err(|_| unavailable())?
                .code()
                .ok_or_else(unavailable)?,
            result,
        ))
    })
    .await
    .map_err(|_| unavailable())?
}

pub(super) async fn process(
    target: Target,
    fp: &str,
    identity: &Identity,
    xml: Option<&str>,
) -> Result<Value> {
    let (p12, pin) = EnvironmentSecrets
        .signing_material(target, fp)
        .ok_or_else(|| Denied::new(422, "FISCAL_SIGNING_CERTIFICATE_SECRET_UNAVAILABLE"))?;
    process_material((p12,pin),fp,identity,xml).await
}

pub(super) async fn process_material(
    (p12,pin):(String,String), fp:&str, identity:&Identity, xml:Option<&str>,
) -> Result<Value> {
    let mut request =
        json!({"p12":p12,"pin":pin,"fingerprint":fp,"number":identity.0,"type":identity.1});
    if let Some(xml) = xml {
        request["xml"] = json!(xml);
    }
    let (status, output) = run(
        "/usr/bin/python3",
        &["-I", "/opt/billing/xades.py"],
        request.to_string().as_bytes(),
        16 * 1024 * 1024,
    )
    .await?;
    let result: Value = serde_json::from_slice(&output).map_err(|_| unavailable())?;
    match (status, result["error"].as_str()) {
        (
            1,
            Some(
                code @ ("CERTIFICATE_EXPIRED"
                | "CERTIFICATE_NOT_YET_VALID"
                | "CERTIFICATE_IDENTITY_MISMATCH"
                | "CERTIFICATE_IDENTITY_UNVERIFIED"
                | "CERTIFICATE_FINGERPRINT_MISMATCH"
                | "CERTIFICATE_OR_PIN_INVALID"
                | "CERTIFICATE_KEY_INVALID"),
            ),
        ) => return Err(Denied::new(422, code)),
        (0, None) => (),
        _ => return Err(unavailable()),
    }
    if let Some(original) = xml
        && !verify(
            original,
            text(&result, "signed")?,
            text(&result, "certificate")?,
        )
        .await?
    {
        return Err(Denied::new(503, "FISCAL_SIGNATURE_NOT_VERIFIED"));
    }
    Ok(result)
}

async fn verify(original: &str, signed: &str, certificate: &str) -> Result<bool> {
    let cert = STANDARD.decode(certificate).map_err(|_| unavailable())?;
    let mut packet = Vec::new();
    for field in [cert.as_slice(), original.as_bytes()] {
        packet.extend_from_slice(&(field.len() as u32).to_be_bytes());
        packet.extend_from_slice(field);
    }
    packet.extend_from_slice(signed.as_bytes());
    let (status, verified) = run(
        "/usr/bin/java",
        &["-Xmx256m", "-cp", "/opt/billing", "Verify"],
        &packet,
        128,
    )
    .await?;
    Ok(status == 0 && verified == b"VERIFIED")
}

/// Only server-configured fingerprints of public leaf certificates are
/// trusted. The inbound helper never receives the buyer's key material.
pub(in crate::emission) async fn verify_supplier(invoice: &xml::Supplier) -> Result<()> {
    let no_trust = || Denied::new(503, "SUPPLIER_TRUST_UNAVAILABLE");
    let config = std::env::var("BILLING_SUPPLIER_CERT_SHA256").map_err(|_| no_trust())?;
    let pins: Vec<_> = config.split(',').collect();
    if pins
        .iter()
        .any(|fp| fp.len() != 64 || !fp.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(no_trust());
    }
    let body = json!({"xml":invoice.xml,"pins":pins});
    let (status, output) = run(
        "/usr/bin/python3",
        &["-I", "/opt/billing/xades.py", "supplier"],
        body.to_string().as_bytes(),
        8 * 1024 * 1024,
    )
    .await?;
    let parsed: Value = serde_json::from_slice(&output).map_err(|_| unavailable())?;
    match (status, parsed["error"].as_str()) {
        (
            1,
            Some(
                code @ ("SUPPLIER_SIGNATURE_MISSING"
                | "SUPPLIER_SIGNATURE_INVALID"
                | "SUPPLIER_CERTIFICATE_UNTRUSTED"),
            ),
        ) => return Err(Denied::new(422, code)),
        (1, Some("CERTIFICATE_IDENTITY_UNVERIFIED")) => {
            return Err(Denied::new(422, "SUPPLIER_IDENTITY_MISMATCH"));
        }
        (0, None) => (),
        _ => return Err(unavailable()),
    }
    if !verify(
        text(&parsed, "original")?,
        &invoice.xml,
        text(&parsed, "certificate")?,
    )
    .await?
    {
        return Err(Denied::new(422, "SUPPLIER_SIGNATURE_INVALID"));
    }
    if parsed["number"] != invoice.number || parsed["type"] != invoice.fiscal_type {
        return Err(Denied::new(422, "SUPPLIER_IDENTITY_MISMATCH"));
    }
    xml::validation::signed(Kind::Invoice, &invoice.xml).await
}

pub(in crate::emission) async fn authority(
    invoice:&[u8], xml:&str, clave:&str, decision:&str, pin:&str, sequence:Option<&str>,
) -> Result<bool> {
    let signed=std::str::from_utf8(invoice).map_err(|_|unavailable())?;
    let data=json!({"invoice":signed,"xml":xml,"pin":pin,"decision":decision,"clave":clave,"receiverSequence":sequence});
    let (status,result)=run(
        "/usr/bin/python3", &["-IB","-c", include_str!("authority.py")],
        data.to_string().as_bytes(),64,
    ).await?;
    match (status,result.as_slice()){
        (0,b"VERIFIED")=>Ok(false),
        (0,b"VERIFIED_53")=>Ok(true),
        _=>Err(Denied::new(422,"FISCAL_AUTHORITY_RESPONSE_INVALID")),
    }
}
