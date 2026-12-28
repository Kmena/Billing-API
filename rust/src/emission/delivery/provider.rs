//! Shared token custody. The legacy HTTP loopback simulator is never used
//! as a fallback for the fixed TLS peer.
use super::worker::{Job, Outcome};
use super::*;
use axum::http::HeaderValue;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

pub struct Provider {
    port: u16,
    vault: PathBuf,
}
impl Provider {
    pub fn new() -> Result<Self> {
        let port = if secure(){
            https::pin()?;
            for name in ["SSLKEYLOGFILE","SSL_CERT_FILE","SSL_CERT_DIR","CURL_CA_BUNDLE","OPENSSL_CONF","CURL_SSL_BACKEND"]{
                if env::var_os(name).is_some(){return Err(blocked())}
            }
            0
        }else{env::var("BILLING_SIMULATOR_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|p| *p > 1024)
            .ok_or_else(blocked)?};
        let vault = fs::canonicalize(env::var("BILLING_TOKEN_DIR").map_err(|_| blocked())?)
            .map_err(|_| blocked())?;
        let m = fs::metadata(&vault).map_err(|_| blocked())?;
        if !enabled() || !m.is_dir() || m.mode() & 0o077 != 0 {
            return Err(blocked());
        }
        if let Some(path) = env::var_os("LOCAL_STORAGE_PATH") {
            let store = fs::canonicalize(path).map_err(|_| blocked())?;
            let dir = fs::metadata(&store).map_err(|_| blocked())?;
            if !dir.is_dir() || store.starts_with(&vault) || vault.starts_with(&store)
                || (m.dev(), m.ino()) == (dir.dev(), dir.ino()) {
                return Err(blocked());
            }
        }
        Ok(Self { port, vault })
    }
    // Private, transient worker vault, separate from jobs, logs and XML.
    // Versioned paths prevent a late token response from replacing a newer one.
    fn path(&self, j: &Job, v: i64) -> PathBuf {
        self.vault.join(format!("{}-{v}", j.id))
    }
    fn save(&self, j: &Job, body: &Value) -> Result<()> {
        let token = text(body, "access_token")?;
        if token.len() > 8192 || HeaderValue::from_str(token).is_err() {
            return Err(blocked());
        }
        self.write(j,token)
    }
    pub(super) fn write(&self,j:&Job,token:&str)->Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.path(j, j.version))
            .map_err(|_| blocked())?;
        file.write_all(token.as_bytes()).map_err(|_| blocked())
    }
    pub fn discard(&self, j: &Job, v: i64) {
        let _ = fs::remove_file(self.path(j, v));
    }
    pub(super) fn cached(&self, j: &Job) -> Option<String> {
        if !matches!(j.doc.target.environment, Environment::Sandbox) {
            return None;
        }
        let path = self.path(j, j.token);
        if secure() || simulation() {
            let meta = fs::symlink_metadata(&path).ok()?;
            if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.len() > 65536 { return None; }
        }
        fs::read_to_string(path).ok()
    }
    pub fn token(&self, j: &Job,secret:&str) -> Option<String> {
        self.cached(j)
            .and_then(|v| if secure() {
                https::load(j,&v,secret)
            } else {
                // A TLS cache envelope is JSON, never an HTTP bearer token.
                (v.len() <= 8192 && v.bytes().all(|b| b.is_ascii_alphanumeric() ||
                    b"-._~+/=".contains(&b))).then_some(v)
            })
            .filter(|v| !v.is_empty() && HeaderValue::from_str(v).is_ok())
    }
    pub async fn call(&self, j: &Job, body: Value, token: &str) -> Outcome {
        let (method, path) = match j.phase.as_str() {
            "TOKEN" => ("POST", "/token".to_owned()),
            "VALIDATE" => ("GET", "/validate".to_owned()),
            "POST" => ("POST", "/recepcion".to_owned()),
            "QUERY" => ("GET", j.path()),
            _ => return Outcome::review("ERROR_PHASE"),
        };
        let payload = if method == "POST" {
            body.to_string()
        } else {
            String::new()
        };
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nX-Job-Id: {}\r\nX-Lease: {}\r\nX-Correlation-Id: {}\r\nContent-Length: {}\r\n\r\n{payload}",
            self.port,
            j.id,
            j.version,
            j.correlation,
            payload.len()
        );
        let Ok(Ok(socket)) = timeout(
            Duration::from_millis(400),
            TcpStream::connect(("127.0.0.1", self.port)),
        )
        .await
        else {
            // No socket was passed to exchange, so no bytes were written.
            return j.connection_failed();
        };
        let Ok(Ok(r)) = timeout(Duration::from_millis(1200), exchange(socket, &request)).await
        else {
            return j.ambiguous("ERROR_TRANSPORT", 0);
        };
        let mut out = match r.code {
            401 if j.phase == "TOKEN" => Outcome::review("ERROR_CREDENTIALS"),
            401 if j.phase == "POST" && j.single() => j.unknown("ERROR_TOKEN_EXPIRED", r.delay),
            401 if j.repeated_unauthorized && matches!(j.phase.as_str(),"QUERY"|"VALIDATE") =>
                Outcome::review("ERROR_AUTH_REJECTED"),
            401 => j.renew("ERROR_TOKEN_EXPIRED"),
            429 => j.retry("ERROR_RATE_LIMIT", r.delay),
            500..=599 => j.ambiguous("ERROR_PROVIDER", r.delay),
            404 if j.phase == "QUERY" => j.retry("ERROR_NOT_FOUND", r.delay),
            201 if j.phase == "POST" => {
                let expected = j.path();
                let mut out = Outcome::next("QUERY", "ACKNOWLEDGED");
                if r.location.as_deref() == Some(expected.as_str()) {
                    out.location = Some(expected)
                }
                out
            }
            200 if j.phase == "TOKEN" && self.save(j, &r.body).is_ok() => {
                Outcome::next(&j.continuation, "AUTHENTICATED")
            }
            200 if j.phase == "VALIDATE" && r.body["valid"] == true => {
                Outcome::next("POST", "VALIDATED")
            }
            200 if j.phase == "QUERY" => j.decision(&r.body),
            _ if j.phase == "POST" => j.unknown("ERROR_UNCONFIRMED", r.delay),
            _ => Outcome::review("ERROR_PROVIDER_CONTRACT"),
        };
        out.http = Some(i32::from(r.code));
        out.delay = out.delay.max(r.delay);
        out
    }
}

impl Job {
    fn path(&self) -> String {
        if self.mr() {
            format!("/recepcion/{}-{}", self.clave, self.sequence)
        } else {
            format!("/recepcion/{}", self.clave)
        }
    }
    pub(super) fn decision(&self, body: &Value) -> Outcome {
        self.decision_for(body, false)
    }

    pub(super) fn decision_for(&self, body: &Value, tls:bool) -> Outcome {
        // The HTTPS envelope only mandates clave, fecha and ind-estado.
        // Optional identifiers must agree. The signed authority document
        // always has to bind the exact receiver sequence before finality.
        if body["clave"] != self.clave
            || body.get("companyId").is_some_and(|v|v!=&self.doc.target.company.to_string())
            || (if self.mr() {
                (!tls && (body.get("companyId").is_none() || body.get("consecutivoReceptor").is_none()))
                    || ["consecutivoReceptor","consecutivo-receptor","numeroConsecutivoReceptor"].iter()
                        .any(|k|body.get(*k).is_some_and(|v|v!=&self.sequence))
            } else {
                ["consecutivoReceptor","consecutivo-receptor","numeroConsecutivoReceptor"].iter()
                    .any(|k|body.get(*k).is_some_and(|v|!v.is_null()))
            })
        {
            return Outcome::review("ERROR_IDENTITY");
        }
        if tls && !body["fecha"].as_str().is_some_and(|s|chrono::DateTime::parse_from_rfc3339(s).is_ok()) {
            return Outcome::review("ERROR_PROVIDER_CONTRACT");
        }
        let status = match body["ind-estado"].as_str() {
            Some("aceptado") => "ACCEPTED",
            Some("rechazado") => "REJECTED",
            Some("procesando" | "recibido") => return self.retry("PROCESSING", 0),
            _ => return Outcome::review("ERROR_STATUS"),
        };
        let Some(xml) = body["respuesta-xml"]
            .as_str()
            .and_then(|v| STANDARD.decode(v).ok())
            .and_then(|b| String::from_utf8(b).ok())
            .filter(|s| access::invoice_xml_allowed(s))
        else {
            return Outcome::review("ERROR_EVIDENCE");
        };
        let mut out = Outcome::next("", status);
        out.xml = Some(xml);
        out
    }
}

struct Reply {
    code: u16,
    delay: i64,
    location: Option<String>,
    body: Value,
}
async fn exchange(mut socket: TcpStream, request: &str) -> Result<Reply> {
    socket
        .write_all(request.as_bytes())
        .await
        .map_err(|_| blocked())?;
    let mut bytes = Vec::new();
    socket
        .take(2_097_153)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| blocked())?;
    if bytes.len() > 2_097_152 {
        return Err(blocked());
    }
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut r = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(n) = r.parse(&bytes).map_err(|_| blocked())? else {
        return Err(blocked());
    };
    let header = |key: &str| {
        r.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(key))
            .and_then(|h| std::str::from_utf8(h.value).ok())
    };
    let delay = header("retry-after").map_or(0, |s| {
        let secs = s
            .parse::<u64>()
            .ok()
            .or_else(|| {
                httpdate::parse_http_date(s).ok().map(|date| {
                    date.duration_since(SystemTime::now())
                        .map_or(0, |t| t.as_secs() + 1)
                })
            })
            .unwrap_or(0);
        secs.min(31_536_000) as i64 * 1000
    });
    Ok(Reply {
        code: r.code.ok_or_else(blocked)?,
        delay,
        location: header("location").map(str::to_owned),
        body: serde_json::from_slice(&bytes[n..]).unwrap_or_default(),
    })
}
