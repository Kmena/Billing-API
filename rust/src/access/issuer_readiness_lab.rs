//! Only the verified synthetic issuer supplies the signing process.
use super::{Resolution, enabled};
use crate::access::{SecretKind, SecretProvider};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use sha2::{Digest,Sha256};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct Readiness {
    connection: Option<String>,
    certificate: Option<String>,
    pin: Option<String>,
}

impl SecretProvider for Readiness {
    fn available(&self, kind: SecretKind, reference: &str) -> bool {
        let expected = match kind {
            SecretKind::Hacienda => &self.connection,
            SecretKind::Certificate => &self.certificate,
            SecretKind::Pin => &self.pin,
        };
        expected.as_deref() == Some(reference)
    }
}

fn inspect(data: &[u8], tenant: Uuid, company: Uuid) -> Option<Readiness> {
    let packet: Value = serde_json::from_slice(data).ok()?;
    if packet["companyId"] != company.to_string() || packet["tenantId"] != tenant.to_string() {
        return None;
    }
    let entries = packet["env"].as_object()?;
    if entries.len() != 3 { return None; }
    let connection = format!("hacienda-conn/{company}/SANDBOX/");
    let cert = format!("fiscal-certs/{company}/sandbox/cert-");
    let mut checked = Readiness::default();
    for (reference, value) in entries {
        if let Some(generation) = reference.strip_prefix(&connection) {
            let id = Uuid::parse_str(generation).ok()?;
            let account:Value = serde_json::from_str(value.as_str()?).ok()?;
            if id.is_nil() || generation != id.to_string() || !account["username"].as_str()?
                .ends_with("@ba01.invalid") || account["password"].as_str()?.trim().is_empty() {
                return None;
            }
            checked.connection = Some(reference.clone());
        }
        if let Some(fp) = reference.strip_prefix(&cert) {
            let envelope:Value = serde_json::from_str(value.as_str()?).ok()?;
            let raw = STANDARD.decode(envelope["pkcs12Base64"].as_str()?).ok()?;
            let pin = format!("fiscal-certs/{company}/sandbox/pin-{fp}");
            if raw.is_empty() || fp != format!("{:x}",Sha256::digest(&raw))
                || entries.get(&pin)?.as_str()?.trim().is_empty() { return None; }
            checked.certificate = Some(reference.clone());
            checked.pin = Some(pin);
        }
    }
    checked.connection.as_ref()?;
    checked.certificate.as_ref()?;
    Some(checked)
}

#[cfg(target_os="linux")]
fn checked_packet(tenant: Uuid, company: Uuid) -> Option<(Readiness,Vec<u8>)> {
    use std::{fs,io::Read,os::unix::fs::{MetadataExt,OpenOptionsExt},path::Path};
    const MAX:u64 = 2_097_152;
    let directory = Path::new("/exchange/issuers").join(company.to_string());
    if directory.canonicalize().ok()? != directory { return None; }
    let file = fs::OpenOptions::new().read(true).custom_flags(0x20000) // Linux O_NOFOLLOW
        .open(directory.join("app.json")).ok()?;
    let info=file.metadata().ok()?;
    if !info.is_file() || info.nlink()!=1 || info.uid()!=10001
        || info.mode() & 0o777 != 0o600 || info.len()>MAX { return None; }
    let mut bytes=Vec::new();
    file.take(MAX+1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX { return None; }
    Some((inspect(&bytes,tenant,company)?,bytes))
}

#[cfg(not(target_os="linux"))]
fn checked_packet(_:Uuid,_:Uuid) -> Option<(Readiness,Vec<u8>)> { None }

fn material(checked:&Readiness, bytes:&[u8], company:Uuid, fp:&str) -> Option<(String,String)> {
    let cert=format!("fiscal-certs/{company}/sandbox/cert-{fp}");
    let pin=format!("fiscal-certs/{company}/sandbox/pin-{fp}");
    if !checked.available(SecretKind::Certificate,&cert) ||
       !checked.available(SecretKind::Pin,&pin) { return None; }
    let packet:Value=serde_json::from_slice(bytes).ok()?;
    let envelope:Value=serde_json::from_str(packet["env"][&cert].as_str()?).ok()?;
    Some((envelope["pkcs12Base64"].as_str()?.to_owned(),packet["env"][&pin].as_str()?.to_owned()))
}

pub(crate) async fn for_signer(scope:&Resolution, fp:&str) -> Option<(String,String)> {
lab_span!("material.signer");
    if !enabled() || scope.read_only { return None; }
    let (tenant,company,fp)=(scope.tenant,scope.company,fp.to_owned());
    tokio::task::spawn_blocking(move || {
        let (checked,bytes)=checked_packet(tenant,company)?;
        material(&checked,&bytes,company,&fp)
    }).await.ok().flatten()
}

// One isolated fixture read per action. Never populate process-wide
// environment variables, copy certificate material to the caller or log it.
pub(crate) async fn delivery_packet(scope:&Resolution,reference:&str,fp:&str) -> Option<String> {
lab_span!("material.delivery");
    if !enabled() || scope.read_only || !scope.worker { return None; }
    let (tenant,company)=(scope.tenant,scope.company);
    let reference=reference.to_owned();
    let cert=format!("fiscal-certs/{company}/sandbox/cert-{fp}");
    #[cfg(feature="lab-multi")]
    let (task_span,marker)=(crate::activation::enter("material.blocking"),crate::activation::Blocking::new());
    #[cfg(feature="lab-multi")]
    let started=marker.clone();
    let data=tokio::task::spawn_blocking(move || {
        #[cfg(feature="lab-multi")]
        started.arrived();
        let (checked,bytes)=checked_packet(tenant,company)?;
        if !checked.available(SecretKind::Hacienda,&reference)
            || !checked.available(SecretKind::Certificate,&cert) { return None; }
        let data:Value=serde_json::from_slice(&bytes).ok()?;
        let value=data["env"][&reference].as_str()?;
        let account:Value=serde_json::from_str(value).ok()?;
        let number=account["username"].as_str()?.strip_prefix("synthetic")?.strip_suffix("@ba01.invalid")?;
        if number.is_empty() || number.len()>6 || number.starts_with('0')
            || !number.bytes().all(|v|v.is_ascii_digit()) {return None;}
        Some(value.to_owned())
    }).await.ok().flatten();
    #[cfg(feature="lab-multi")]
    marker.began(task_span,"material.wait");
    data
}

pub(crate) async fn check(scope:&Resolution) -> Readiness {
lab_span!("material.readiness");
    if !enabled() { return Readiness::default(); }
    let (tenant,company)=(scope.tenant,scope.company);
    tokio::task::spawn_blocking(move || checked_packet(tenant,company).map(|(checked,_)|checked))
        .await.ok().flatten().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn check_exact_identity_generation_and_digest_without_files() {
        let (tenant,company,other)=(Uuid::new_v4(),Uuid::new_v4(),Uuid::new_v4());
        let connection=format!("hacienda-conn/{company}/SANDBOX/{other}");
        let fp=format!("{:x}",Sha256::digest(b"synthetic"));
        let cert=format!("fiscal-certs/{company}/sandbox/cert-{fp}");
        let pin=format!("fiscal-certs/{company}/sandbox/pin-{fp}");
        let mut record=json!({"tenantId":tenant.to_string(),"companyId":company.to_string(),"env":{
            (connection.clone()):json!({"username":"fixture@ba01.invalid","password":"test"}).to_string(),
            (cert.clone()):json!({"pkcs12Base64":STANDARD.encode(b"synthetic")}).to_string(),
            (pin.clone()):"test"}});
        let bytes=record.to_string();
        let checked=inspect(bytes.as_bytes(),tenant,company).unwrap();
        assert!(checked.available(SecretKind::Certificate,&cert));
        assert!(material(&checked,bytes.as_bytes(),company,&fp).is_some());
        assert!(material(&checked,bytes.as_bytes(),other,&fp).is_none());
        assert!(material(&checked,bytes.as_bytes(),company,&"0".repeat(64)).is_none());
        assert!(checked.available(SecretKind::Pin,&pin));
        assert!(checked.available(SecretKind::Hacienda,&connection));
        assert!(!checked.available(SecretKind::Hacienda,&cert));
        assert!(!checked.available(SecretKind::Hacienda,&connection.replace(&other.to_string(),&tenant.to_string())));
        assert!(inspect(bytes.as_bytes(),other,company).is_none());
        assert!(inspect(bytes.as_bytes(),tenant,other).is_none());
        record["env"][&cert]=json!(json!({"pkcs12Base64":STANDARD.encode(b"changed")}).to_string());
        assert!(inspect(record.to_string().as_bytes(),tenant,company).is_none());
        record["env"].as_object_mut().unwrap().remove(&pin);
        assert!(inspect(record.to_string().as_bytes(),tenant,company).is_none());
    }
}
