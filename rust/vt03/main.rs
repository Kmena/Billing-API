//! Single-order VT03. A durable reservation is never reopened, even on failure.
mod tls;
use base64::{Engine,engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Value,json};
use std::{io::{self,Read,Write},fs::{File,OpenOptions},os::unix::fs::OpenOptionsExt,time::{SystemTime,UNIX_EPOCH},process::ExitCode};
use tls::{Action,Reply};

type Check<T> = Result<T,&'static str>;


use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use sha2::{Digest,Sha256};
use std::{process::{Command,Stdio},path::Path};
const XML_SHA:&str="044dd37bb295169af4b13ad6115afd1bbcbdc590ba73246c872c1d5b767fa3f6";
const ORDER:&[u8]=b"rf01-vt03-044dd37bb295169a";
const LOCK:&str="/evidence/submit.lock";
#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
struct Credentials{username:String,password:String,archive_key:String,payload:Packet}
#[derive(Deserialize,Serialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
struct Packet{clave:String,fecha:String,emisor:Party,receptor:Party,comprobante_xml:String}
#[derive(Deserialize,Serialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
struct Party{tipo_identificacion:String,numero_identificacion:String}

fn auxiliary(mode:&str,packet:&Value)->Check<Vec<u8>>{
    let mut child=Command::new("/usr/bin/python3").env_clear()
        .args(["-IB","-c",include_str!("private.py"),mode])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|_|"local_engine")?;
    let result=child.stdin.take().ok_or("local_pipe")?.write_all(packet.to_string().as_bytes());
    let out=child.wait_with_output().map_err(|_|"local_engine")?;
    if !out.status.success()||result.is_err(){return Err("local_validation")}
    Ok(out.stdout)
}
fn digest(raw:&[u8])->String{format!("{:x}",Sha256::digest(raw))}
fn parse(raw:&[u8])->Check<Credentials>{
    if raw.len()>2_000_000||raw.iter().find(|b|!b.is_ascii_whitespace())!=Some(&b'{'){return Err("input_limit")}
    let c:Credentials=serde_json::from_slice(raw).map_err(|_|"input_format")?;
    for s in [&c.username,&c.password]{
        if s.trim().is_empty()||s.chars().any(char::is_control)||s.len()>4096{return Err("invalid_credentials_format")}
    }
    if STANDARD.decode(&c.archive_key).map_err(|_|"archive_key")?.len()!=32{return Err("archive_key")}
    let key=&c.payload.clave;
    if !key.starts_with("506")||key.len()!=50||!key.bytes().all(|b|b.is_ascii_digit()){return Err("invalid_key_format")}
    let xml=STANDARD.decode(&c.payload.comprobante_xml).map_err(|_|"invoice_base64")?;
    if digest(&xml)!=XML_SHA{return Err("invoice_fingerprint")}
    auxiliary("invoice",&json!(&c.payload)).map_err(|_|"invoice_correlation")?;
    Ok(c)
}

fn form(c:&Credentials)->String{
    form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id","api-stag")
        .append_pair("grant_type","password")
        .append_pair("username",&c.username)
        .append_pair("password",&c.password).finish()
}
fn now()->Check<u64>{
    Ok(SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_|"clock")?.as_millis() as u64)
}
fn record(file:&mut File,event:Value)->Check<()>{
    let mut line=serde_json::to_vec(&event).map_err(|_|"encoding")?;
    line.push(b'\n');
    file.write_all(&line).and_then(|_|file.sync_all()).map_err(|_|"audit_write")
}

#[derive(Deserialize)]
struct Token{access_token:String,token_type:String,expires_in:u64}
fn validate(token:&Token,start:u64,current:u64)->Check<u64>{
    if !token.token_type.eq_ignore_ascii_case("bearer")||token.access_token.is_empty()
        ||token.access_token.len()>32768||!token.access_token.bytes().all(|b|b.is_ascii_alphanumeric()||b"-._~+/=".contains(&b)){
        return Err("token_format")
    }
    let mut end=token.expires_in.checked_mul(1000).and_then(|n|n.checked_add(start)).ok_or("token_time")?;
    // Check local timing only. JWT claims are not a signature verification.
    let parts:Vec<_>=token.access_token.split('.').collect();
    if parts.len()==3{
        let payload=URL_SAFE_NO_PAD.decode(parts[1]).map_err(|_|"token_payload")?;
        let info:Value=serde_json::from_slice(&payload).map_err(|_|"token_payload")?;
        let exp=info["exp"].as_u64().and_then(|n|n.checked_mul(1000)).ok_or("token_exp")?;
        end=end.min(exp);
        if let Some(nbf)=info.get("nbf"){
            if nbf.as_u64().ok_or("token_nbf")?>current/1000{return Err("token_early")}
        }
    }
    if current<start||current>=end{return Err("token_time")}
    Ok(end)
}

fn durable(path:&str)->Check<File>{
    let f=OpenOptions::new().create_new(true).write(true).mode(0o600).open(path).map_err(|_|"exclusive_create")?;
    File::open("/evidence").and_then(|d|d.sync_all()).map_err(|_|"audit_directory")?;
    Ok(f)
}
fn persist(path:&str,bytes:&[u8])->Check<()>{
    let mut file=durable(path)?;
    file.write_all(bytes).and_then(|_|file.sync_all()).map_err(|_|"storage_write")?;
    if std::fs::read(path).map_err(|_|"storage_read")?!=bytes{return Err("readback")}
    Ok(())
}
fn run_id()->Check<String>{
    let mut bytes=[0u8;16];
    File::open("/dev/urandom").and_then(|mut f|f.read_exact(&mut bytes)).map_err(|_|"random")?;
    Ok(format!("{:032x}",u128::from_be_bytes(bytes)))
}
fn absent(reason:&str,key:&str)->bool{
    let Some((label,value))=reason.split_once('=') else{return false};
    label.trim().eq_ignore_ascii_case("No existe el recurso con Clave") &&
        (value.trim()==key||value.trim()==format!("[{key}]"))
}
#[derive(Deserialize)]
struct Status{
    clave:String,#[serde(rename="ind-estado")] state:String,
    #[serde(rename="respuesta-xml")] xml:Option<String>,
    #[serde(rename="consecutivoReceptor")] receiver:Option<Value>
}
const PASS:&str="PASS";
const FAIL:&str="FAIL";
const BLOCKED:&str="BLOCKED";
const SKIP:&str="NOT_EXECUTED";
struct Report{
    mode:&'static str,run:String,auth:&'static str,token:&'static str,pre:&'static str,
    receipt:&'static str,query:&'static str,answer:&'static str,state:&'static str,
    seq:u32,expiry:u64,posted:bool,wrote:Option<bool>,reserved:bool,
}
impl Report{
    fn summary(&self,detail:&str)->Value{
        json!({"run":self.run,"detail":detail,"mode":self.mode,
            "RUST_STAG_AUTHENTICATION":self.auth,"RUST_STAG_TOKEN":self.token,
            "RUST_STAG_PREFLIGHT":self.pre,"RUST_STAG_RECEIPT":self.receipt,
            "RUST_STAG_STATUS_QUERY":self.query,"RUST_STAG_RESPONSE_XML":self.answer,
            "state":self.state,"reservation_present":self.reserved,
            "FISCAL_POST_ATTEMPTS":u8::from(self.posted),
            "FISCAL_DOCUMENTS_SUBMITTED":self.wrote.map(u8::from),
            "PRODUCTION_REQUESTS":0})
    }
    fn request(&mut self,file:&mut File,action:Action<'_>,c:&Credentials)->Check<(u64,Reply)>{
        self.seq+=1;
        let id=self.seq;
        let operation=action.label();
        let start=now()?;
        let fiscal=matches!(action,Action::Submit{..});
        let private=fiscal||matches!(action,Action::Query{..});
        record(file,json!({"id":id,"operation":operation,"phase":"before","utc_ms":start,
            "order_sha256":XML_SHA,"run":self.run}))?;
        if private&&now()?>=self.expiry{return Err("token_expired")}
        if fiscal{
            if self.mode!="submit"||self.pre!=PASS||self.posted||!self.reserved{return Err("blocked_submit")}
            self.posted=true;
            self.wrote=None;
        }
        let r=match tls::send(&action){
            Ok(reply)=>reply,
            Err(reason)=>{
                record(file,json!({"id":id,"operation":operation,"phase":"after","utc_ms":now()?,"failure":reason}))?;
                return Err(reason)
            }
        };
        if fiscal{self.wrote=Some(r.wrote_http)}
        let info=json!({"id":id,"operation":operation,"phase":"after","utc_ms":now()?,
            "curl_code":r.curl,"http_code":r.http,"tls_verified":r.tls_ok(),
            "verify_code":r.verify,"tcp_us":r.connected_us,"tls_us":r.handshake_us,
            "http_written":r.wrote_http});
        record(file,info.clone())?;
        if private {
            let path=format!("/evidence/{}-{id}.aesgcm",self.run);
            let mut packet=json!({"key":c.archive_key,"operation":operation,"http":r.http,
                "headers":r.headers,"run":self.run,"id":id,"order_sha256":XML_SHA});
            match std::str::from_utf8(&r.body){
                Ok(body)=>packet["body"]=json!(body),
                Err(_)=>packet["bodyBase64"]=json!(STANDARD.encode(&r.body)),
            }
            let sealed=auxiliary("seal",&packet).map_err(|_|"archive_encrypt")?;
            if !sealed.starts_with(b"VT03\x01")||sealed.len()<33{return Err("archive_format")}
            persist(&path,&sealed)?;
            record(file,json!({"id":id,"phase":"archived","path":path,"sha256":digest(&sealed),"utc_ms":now()?}))?;
        }
        println!("{info}");
        Ok((start,r))
    }

    fn check_status(&mut self,r:&Reply,key:&str)->Check<()>{
        self.query=FAIL;
        if !r.ok(){return Err("status_http")}
        let s:Status=serde_json::from_slice(&r.body).map_err(|_|"status_payload")?;
        if s.clave!=key||s.receiver.is_some(){return Err("status_identity")}
        self.state=match s.state.as_str(){
            "aceptado"=>"aceptado","rechazado"=>"rechazado","recibido"=>"recibido",
            "procesando"=>"procesando","error"=>"error",_=>return Err("status_format")
        };
        self.query=PASS;
        if self.state=="error"{return Err("provider_error")}
        if matches!(self.state,"aceptado"|"rechazado"){
            self.answer=FAIL;
            let xml=s.xml.ok_or("missing_xml")?;
            let decision=if self.state=="aceptado"{"1"}else{"3"};
            auxiliary("answer",&json!({"xml":xml,"decision":decision,"clave":key})).map_err(|_|"answer_identity")?;
            self.answer=PASS;
        }
        Ok(())
    }
    fn run(&mut self,file:&mut File)->Check<()>{
        self.reserved=Path::new(LOCK).try_exists().map_err(|_|"reservation_check")?;
        match self.mode{
            "submit"|"preflight"=>{
                self.pre=BLOCKED;
                if self.mode=="submit"{self.receipt=BLOCKED;}
                if self.reserved{return Err("order_reserved")}
            }
            "query"=>self.query=BLOCKED,
            _=>return Err("mode"),
        }
        let mut raw=Vec::new();
        io::stdin().take(2_000_001).read_to_end(&mut raw).map_err(|_|"input")?;
        let c=parse(&raw)?;
        self.auth=FAIL;
        let (start,r)=self.request(file,Action::Authenticate(&form(&c)),&c)?;
        if !r.ok(){return Err("oauth_http")}
        self.token=FAIL;
        let token:Token=serde_json::from_slice(&r.body).map_err(|_|"token_payload")?;
        self.expiry=validate(&token,start,now()?)?;
        self.auth=PASS;
        self.token=PASS;
        let key=&c.payload.clave;
        let bearer=&token.access_token;
        let (_,get)=self.request(file,Action::Query{key,bearer},&c)?;
        if self.mode=="query"{return self.check_status(&get,key)}
        self.pre=FAIL;
        if get.curl!=0||!get.tls_ok(){return Err("preflight_transport")}
        if get.http==200{
            self.check_status(&get,key)?;
            return Err("already_received")
        }
        // Only the pre-submission GET reaches this decision. A status query
        // (including after a lost response) can never authorize a submission.
        if !matches!(get.http,400|404){return Err("preflight_http")}
        let cause=get.headers.get("x-error-cause").ok_or("absence_missing")?;
        let missing=match get.http {
            400=>get.body.is_empty() && cause==&format!("El comprobante [{key}] no ha sido recibido."),
            404=>absent(cause,key),
            _=>false,
        };
        if !missing{return Err("absence_unconfirmed")}
        self.reserved=Path::new(LOCK).try_exists().map_err(|_|"reservation_check")?;
        if self.reserved{return Err("order_reserved")}
        self.pre=PASS;
        if self.mode=="preflight"{return Ok(())}
        let body=serde_json::to_vec(&c.payload).map_err(|_|"json")?;
        if now()?.saturating_add(3000)>=self.expiry{return Err("token_window")}
        let receipt=json!({"run":self.run,"utc_ms":now()?,"order_sha256":XML_SHA,"packet_sha256":digest(&body)});
        if persist(LOCK,receipt.to_string().as_bytes()).is_err(){
            self.reserved=Path::new(LOCK).try_exists().unwrap_or(true);
            return Err("reservation_failed")
        }
        self.reserved=true;
        self.receipt=FAIL;
        let (_,sent)=self.request(file,Action::Submit{body:&body,bearer},&c)?;
        if sent.curl!=0||!sent.tls_ok()||!sent.wrote_http{return Err("outcome_unknown")}
        if !matches!(sent.http,201|202){return Err("receipt_http")}
        if let Some(location)=sent.headers.get("location"){
            let location=location.strip_suffix('/').unwrap_or(location);
            if location!=format!("{}/{key}",tls::API)&&location!=format!("/recepcion/v1/recepcion/{key}"){
                return Err("receipt_location")
            }
        }
        if let Ok(value)=serde_json::from_slice::<Value>(&sent.body){
            if let Some(k)=value.get("clave"){
                if k.as_str()!=Some(key){return Err("receipt_identity")}
            }
        }
        self.receipt=PASS;
        self.state="pending_query";
        Ok(())
    }
}
fn execute(report:&mut Report)->Check<()>{
    if ["SSLKEYLOGFILE","SSL_CERT_FILE","SSL_CERT_DIR","CURL_CA_BUNDLE","OPENSSL_CONF","CURL_SSL_BACKEND"]
        .iter().any(|v|std::env::var_os(v).is_some()){return Err("invalid_runtime")}
    if std::fs::read("/evidence/order.id").map_err(|_|"order_missing")?!=ORDER{return Err("order_id")}
    report.run=run_id()?;
    let mut file=durable(&format!("/evidence/{}.jsonl",report.run))?;
    let result=report.run(&mut file);
    record(&mut file,report.summary(result.err().unwrap_or("complete")))?;
    result
}
fn main()->ExitCode{
    std::panic::set_hook(Box::new(|_|{}));
    let mode=match std::env::args().collect::<Vec<_>>().as_slice(){
        [_,s] if s=="--submit"=>"submit",
        [_,s] if s=="--preflight"=>"preflight",
        [_,s] if s=="--query"=>"query",
        _=>"invalid"
    };
    let mut report=Report{mode,run:String::new(),auth:BLOCKED,token:BLOCKED,pre:SKIP,
        receipt:SKIP,query:SKIP,answer:SKIP,state:"unknown",seq:0,expiry:0,posted:false,
        wrote:Some(false),reserved:false};
    let result=execute(&mut report);
    println!("{}",report.summary(result.err().unwrap_or("complete")));
    if result.is_ok(){ExitCode::SUCCESS}else{ExitCode::FAILURE}
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn no_broad_absence(){
        let key="506111";
        assert!(absent("No existe el recurso con Clave = [506111]",key));
        assert!(!absent("No existe el recurso con Clave = [506112]",key));
        assert!(!absent("No existe el recurso con Clave = [506111] INVALID",key));
        assert!(!absent("Route not found",key));
    }
    #[test]
    fn token_limits(){
        let mut t=Token{access_token:"sample".into(),token_type:"Bearer".into(),expires_in:10};
        assert_eq!(validate(&t,1000,5000),Ok(11000));
        assert!(validate(&t,1000,11000).is_err());
        t.access_token="lab\r\nbad".into();
        assert!(validate(&t,1000,1000).is_err());
        t.access_token=format!("x.{}.x",URL_SAFE_NO_PAD.encode(br#"{"exp":4}"#));
        assert_eq!(validate(&t,1000,2000),Ok(4000));
        t.expires_in=0;
        assert!(validate(&t,1000,2000).is_err());
    }
}
