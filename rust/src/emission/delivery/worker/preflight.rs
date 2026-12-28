//! One native, DB-free probe. The trusted operator exports a fresh eligibility
//! snapshot and pins both XML objects independently. Nothing is enqueued.
use super::*;
use serde::Deserialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Snapshot {
    username: String,
    password: String,
    tenant: String,
    company: String,
    actor: String,
    order: String,
    request_sha256: String,
    total: String,
    clave: String,
    storage_key: String,
    actor_enabled: bool,
    company_enabled: bool,
    tenant_enabled: bool,
    accepted: bool,
}

fn check(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(blocked()) }
}

fn pin(name: &str) -> Result<String> {
    let hash = env::var(name).map_err(|_| blocked())?;
    check(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))?;
    Ok(hash.to_ascii_lowercase())
}

fn private(path: &str) -> Result<()> {
    let dir = fs::symlink_metadata(path).map_err(|_| blocked())?;
    check(dir.is_dir() && dir.mode() & 0o777 == 0o700)
}

fn isolation() -> Result<()> {
    check(env::var_os("DATABASE_URL").is_none()
        && env::var("BILLING_TOKEN_DIR").as_deref() == Ok("/tokens")
        && env::var("LOCAL_STORAGE_PATH").as_deref() == Ok("/store")
        && route() == Some("STAG"))?;
    private("/tokens")?;
    check(fs::read_dir("/tokens").map_err(|_| blocked())?.next().is_none())?;
    // Check actual Linux mount flags rather than inferring read-only from mode bits.
    let mounts = fs::read_to_string("/proc/self/mountinfo").map_err(|_| blocked())?;
    let mounted = |path: &str, flag: &str, kind: Option<&str>| {
        let mut matches = mounts.lines().filter(|l| l.split_whitespace().nth(4) == Some(path));
        matches.next().is_some_and(|l| {
            l.split_whitespace().nth(5).is_some_and(|s| s.split(',').any(|f| f == flag))
                && kind.is_none_or(|fs| l.split_once(" - ").is_some_and(|(_, rest)|
                    rest.split_whitespace().next() == Some(fs)))
        }) && matches.next().is_none()
    };
    check(mounted("/store", "ro", None) && mounted("/tokens", "rw", Some("tmpfs")))
}

impl Snapshot {
    fn job(&self, digest: String) -> Result<Job> {
        let canonical = |s: &str| {
            let id = uuid(s)?;
            check(!id.is_nil() && id.to_string() == s)?;
            Ok::<_, Denied>(id)
        };
        check(self.accepted && self.actor_enabled && self.company_enabled && self.tenant_enabled
            && digits(&self.clave, 50) && self.clave.starts_with("506")
            && &self.clave[29..31] == "01"
            && self.storage_key.ends_with(".xml") && !self.storage_key.contains('/')
            && [&self.username, &self.password].iter().all(|s| !s.trim().is_empty()
                && s.len() <= 4096 && !s.chars().any(char::is_control)))?;
        let id = self.clave[9..21].trim_start_matches('0');
        let login = self.username.to_ascii_lowercase();
        let local = login.strip_suffix("@stag.comprobanteselectronicos.go.cr")
            .and_then(|s| s.strip_prefix("cpf")).ok_or_else(blocked)?.replace('-', "");
        check(id.len() == 9 && local.trim_start_matches('0') == id)?;
        Ok(Job {
            id: Uuid::new_v4(), version: 1, correlation: Uuid::new_v4(),
            phase: "TOKEN".into(), continuation: "QUERY".into(),
            doc: Document {
                id: Uuid::new_v4(), tenant: canonical(&self.tenant)?,
                target: Target { company: canonical(&self.company)?, environment: Environment::Sandbox },
                kind: Kind::Invoice,
            },
            clave: self.clave.clone(), sequence: self.clave[21..41].into(), token: 1,
            repeated_unauthorized: false, actor: canonical(&self.actor)?, owner: Uuid::new_v4(),
            policy: json!({"single":true}), attempt: 1, posts: 0, grants: 0,
            review_limits: json!({}), acknowledged: true, uncertain: false, signed: Some(digest),
        })
    }

    fn authorize(&self, job: &Job) -> Result<()> {
        check(order_allowed(job.doc.target, "INVOICE", &self.order)
            && permit::preflight(job.doc.tenant, job.doc.target.company, job.actor,
                &self.order, &self.request_sha256, &self.total))
    }

    // Only the exact, externally pinned Rust serialization is admissible here.
    // The final GET additionally verifies the signed authority response against it.
    fn original(&self, bytes: &[u8]) -> Result<()> {
        let xml = std::str::from_utf8(bytes).map_err(|_| blocked())?;
        let field = |tag: &str| xml.split_once(&format!("<{tag}>"))
            .and_then(|(_, tail)| tail.split_once(&format!("</{tag}>"))).map(|v| v.0);
        let number = self.clave[9..21].trim_start_matches('0');
        let issuer = format!("<Identificacion><Tipo>01</Tipo><Numero>{number}</Numero></Identificacion>");
        check(xml.contains("<FacturaElectronica ") && field("Clave") == Some(&self.clave[..])
            && field("NumeroConsecutivo") == Some(&self.clave[21..41])
            && field("Emisor").is_some_and(|s| s.contains(&issuer))
            && payload::units(&json!(field("TotalComprobante")))? == payload::units(&json!(self.total))?)
    }
}

fn journal() -> Result<File> {
    private("/evidence")?;
    let f = OpenOptions::new().write(true).create_new(true).mode(0o600)
        .open("/evidence/worker.jsonl").map_err(|_| blocked())?;
    File::open("/evidence").and_then(|dir| dir.sync_all()).map_err(|_| blocked())?;
    Ok(f)
}

fn now_ms() -> i64 { chrono::Utc::now().timestamp_millis() }

fn record(log: &mut File, mut row: Value) -> Result<()> {
    row["utcMs"] = json!(now_ms());
    writeln!(log, "{row}").and_then(|_| log.sync_all()).map_err(|_| blocked())
}

// The sequence is closed. No caller-supplied string can select a transport action.
fn phase(step: u8) -> Result<&'static str> {
    match step {
        1 | 2 => Ok("TOKEN"),
        3 => Ok("QUERY"),
        _ => Err(blocked()),
    }
}

fn wait_ms(expires: i64, start: i64) -> Result<u64> {
    let left = expires.checked_sub(start).ok_or_else(blocked)?;
    check((1501..=900_000).contains(&left))?;
    Ok(left as u64 + 2000)
}

fn deadline(encoded: &str, token: &str) -> Result<i64> {
    let cached: Value = serde_json::from_str(encoded).map_err(|_| blocked())?;
    check(cached["token"] == token)?;
    cached["expires"].as_i64().ok_or_else(blocked)
}

async fn probe(data: &Snapshot, provider: &Provider, job: &mut Job, signed: &[u8],
               expected: &str, log: &mut File) -> Result<()> {
    let body = json!({"username":data.username, "password":data.password});
    let secret = body.to_string();
    let mut previous = String::new();
    let mut previous_expiry = 0;
    for step in 1..=3 {
        let action = phase(step)?;
        job.phase = action.into();
        let (packet, bearer) = if action == "TOKEN" {
            job.version = i64::from(step);
            job.token = job.version;
            (body.clone(), String::new())
        } else {
            let current = job.token_or_renew(provider.token(job, &secret)).map_err(|_| blocked())?;
            check(current != previous)?;
            (Value::Null, current)
        };
        data.authorize(job)?;
        record(log, json!({"event":"before","phase":action,"attempt":step}))?;
        let result = https::call(provider, job, packet, &bearer, &secret, signed).await;
        record(log, json!({"event":"after","phase":action,"attempt":step,
            "http":result.http,"code":result.code}))?;
        check(result.http == Some(200))?;
        if action == "QUERY" {
            let (leaf, _, response) = result.authority.ok_or_else(blocked)?;
            return check(result.code == "ACCEPTED" && response == expected && leaf == https::pin()?);
        }
        check(result.code == "AUTHENTICATED" && result.next == "QUERY")?;
        job.phase = result.next;
        let current = job.token_or_renew(provider.token(job, &secret)).map_err(|_| blocked())?;
        let raw = provider.cached(job).ok_or_else(blocked)?;
        let expires = deadline(&raw, &current)?;
        if step == 2 {
            check(current != previous && expires > previous_expiry)?;
            record(log, json!({"event":"renewed","distinct":true,"expiresMs":expires}))?;
            continue;
        }
        let start = now_ms();
        let wait = wait_ms(expires, start)?;
        record(log, json!({"event":"valid","expiresMs":expires,"startMs":start,"waitMs":wait}))?;
        let clock = Instant::now();
        sleep(Duration::from_millis(wait)).await;
        let elapsed = clock.elapsed().as_millis();
        // Same cache entry, same scope, valid before, rejected after its actual
        // expiry, beyond even the transport's 1500 ms early-refresh threshold.
        check(elapsed >= u128::from(wait) && now_ms() > expires + 1500
            && provider.cached(job).as_deref() == Some(raw.as_str()))?;
        let renewal = job.token_or_renew(provider.token(job, &secret)).err().ok_or_else(blocked)?;
        check(renewal.next == "TOKEN" && renewal.code == "ERROR_TOKEN_MISSING" && renewal.before_write)?;
        record(log, json!({"event":"expired","elapsedMs":elapsed,"expiresMs":expires,
            "unchanged":true,"next":renewal.next,"code":renewal.code,"unsent":true}))?;
        previous = current;
        previous_expiry = expires;
        provider.discard(job, job.token);
    }
    Err(blocked())
}

async fn run_checked(log: &mut File) -> Result<()> {
    isolation()?;
    let provider = Provider::new()?;
    let signed_hash = pin("BILLING_PREFLIGHT_SIGNED_SHA256")?;
    let response_hash = pin("BILLING_PREFLIGHT_RESPONSE_SHA256")?;
    let mut buf = Vec::new();
    std::io::stdin().take(65537).read_to_end(&mut buf).map_err(|_| blocked())?;
    check(buf.len() <= 65536)?;
    let data: Snapshot = serde_json::from_slice(&buf).map_err(|_| blocked())?;
    buf.fill(0);
    let mut job = data.job(signed_hash.clone())?;
    data.authorize(&job)?;
    let signed = signing::preflight_xml(&data.storage_key, &signed_hash)?;
    data.original(&signed)?;
    let outcome = probe(&data, &provider, &mut job, &signed, &response_hash, log).await;
    for version in [1, 2] { provider.discard(&job, version); }
    check(fs::read_dir("/tokens").map_err(|_| blocked())?.next().is_none())?;
    outcome
}

pub async fn preflight_read_only() -> Result<()> {
    let mut log = journal()?;
    let result = run_checked(&mut log).await;
    record(&mut log, json!({"event":"complete","verified":result.is_ok(),"submissions":0}))?;
    result?;
    println!("{}", json!({"preflight":"VERIFIED","tokenAttempts":2,"queries":1,"submissions":0}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Snapshot {
        Snapshot {
            username: "cpf-01-2345-6789@stag.comprobanteselectronicos.go.cr".into(),
            password: "synthetic".into(),
            tenant: Uuid::new_v4().to_string(), company: Uuid::new_v4().to_string(),
            actor: Uuid::new_v4().to_string(), order: format!("rust-fe-{}", Uuid::new_v4()),
            request_sha256: "a".repeat(64), total: "113".into(),
            clave: "50601012600012345678900100001010000000001100000001".into(),
            storage_key: "original.xml".into(), actor_enabled: true, company_enabled: true,
            tenant_enabled: true, accepted: true,
        }
    }

    #[test]
    fn preflight_only_two_grants_and_one_lookup() {
        for n in 0..=u8::MAX {
            assert_eq!(phase(n).ok(), match n {
                1 | 2 => Some("TOKEN"), 3 => Some("QUERY"), _ => None
            });
        }
        assert_eq!(wait_ms(401_000,101_000).ok(), Some(302_000));
        for left in [-1, 0, 1500, 900_001] { assert!(wait_ms(left,0).is_err()); }
        let mut j = sample().job("b".repeat(64)).unwrap();
        j.phase = "QUERY".into();
        let result = j.token_or_renew(None).err().unwrap();
        assert!(result.before_write && result.next == "TOKEN" && result.code == "ERROR_TOKEN_MISSING");
        j.phase = "POST".into();
        assert_eq!(j.token_or_renew(None).err().unwrap().next, "QUERY");
    }

    #[test]
    fn preflight_requires_enabled_scope_and_exact_document() {
        let mut s = sample();
        let xml = format!("<FacturaElectronica xmlns=\"fixture\"><Clave>{}</Clave>\
            <NumeroConsecutivo>{}</NumeroConsecutivo><Emisor><Identificacion><Tipo>01</Tipo>\
            <Numero>123456789</Numero></Identificacion></Emisor>\
            <TotalComprobante>113.00000</TotalComprobante></FacturaElectronica>", s.clave, &s.clave[21..41]);
        assert!(s.original(xml.as_bytes()).is_ok());
        for wrong in [xml.replace("113.", "114."), xml.replace("123456789","923456789"),
                      xml.replace("506010126","506010127")] {
            assert!(s.original(wrong.as_bytes()).is_err());
        }
        for disabled in 0..7 {
            s = sample();
            match disabled {
                0 => s.company_enabled = false, 1 => s.actor_enabled = false,
                2 => s.tenant_enabled = false, 3 => s.accepted = false,
                4 => s.username = s.username.replace("2345","2346"),
                5 => s.clave.replace_range(29..31, "04"),
                _ => s.actor = Uuid::nil().to_string(),
            }
            assert!(s.job("a".repeat(64)).is_err());
        }
    }
}
