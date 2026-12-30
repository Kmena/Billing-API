//! Shared VT03 protocol with a fixed, compile-time peer. One libcurl action
//! per leased phase. No subprocess, fallback, automatic redirect or retry.
use super::{Result,blocked,signing,provider::Provider,worker::{Job,Outcome}};
use serde_json::json;
use sha2::{Digest, Sha256};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::Value;
use std::time::{SystemTime,UNIX_EPOCH};
type Check<T> = std::result::Result<T,&'static str>;
struct Credentials { username:String, password:String }
mod tls { include!(concat!(env!("OUT_DIR"),"/tls.rs")); }
include!(concat!(env!("OUT_DIR"),"/protocol.rs"));

fn fingerprint(s:&str)->String { format!("{:x}",Sha256::digest(s.as_bytes())) }

pub(in crate::emission) fn pin()->Result<String>{
    let value=std::env::var("BILLING_HACIENDA_CERT_SHA256").map_err(|_|blocked())?;
    if value.len()!=64 || !value.bytes().all(|b|b.is_ascii_hexdigit()) {return Err(blocked())}
    Ok(value.to_ascii_lowercase())
}

// Token versions are only usable for the issuing tenant, order, credential
// generation and peer. Rotating a credential invalidates cached versions.
fn scope(j:&Job, version:i64, secret:&str)->String {
    fingerprint(&format!("{}:{}:{}:{}:{version}:{}:{secret}",j.doc.tenant,j.doc.target.company,j.id,
        j.clave,tls::API))
}
pub(super) fn load(j:&Job, encoded:&str, secret:&str)->Option<String>{
    let stored:Value=serde_json::from_str(encoded).ok()?;
    if stored["scope"]!=scope(j,j.token,secret)
        || now().ok()?.checked_add(1500)? >= stored["expires"].as_u64()? {return None}
    let token=stored["token"].as_str()?;
    if token.is_empty()||token.len()>32768||!token.bytes().all(|b|b.is_ascii_alphanumeric()||b"-._~+/=".contains(&b)){return None}
    Some(token.to_owned())
}
fn accept_token(provider:&Provider,j:&Job,reply:&tls::Reply,start:u64,secret:&str)->Result<()>{
    let response:Token=serde_json::from_slice(&reply.body).map_err(|_|blocked())?;
    let current=now().map_err(|_|blocked())?;
    let expires=validate(&response,start,current).map_err(|_|blocked())?;
    if expires<=current+1500{return Err(blocked())}
    provider.write(j,&json!({"scope":scope(j,j.version,secret),
        "expires":expires,"token":response.access_token}).to_string())
}

fn oauth(body:&Value)->Check<String>{
    let field=|name:&str|body[name].as_str().filter(|s|!s.trim().is_empty()&&s.len()<=4096
        && !s.chars().any(char::is_control)).map(str::to_owned).ok_or("credentials");
    Ok(form(&Credentials{username:field("username")?,password:field("password")?}))
}
fn ack(reply:&tls::Reply,key:&str)->bool{
    if !reply.wrote_http||!matches!(reply.http,201|202){return false}
    if let Some(location)=reply.headers.get("location"){
        let target=location.strip_suffix('/').unwrap_or(location);
        if target!=format!("{}/{key}",tls::API)&&target!=format!("/recepcion/v1/recepcion/{key}"){return false}
    }
    if let Ok(body)=serde_json::from_slice::<Value>(&reply.body)
        && let Some(chosen)=body.get("clave") && chosen!=key {return false}
    true
}
fn retry_delay(reply:&tls::Reply)->i64{
    reply.headers.get("retry-after").and_then(|v|v.parse::<u64>().ok().or_else(||{
        httpdate::parse_http_date(v).ok()?.duration_since(SystemTime::now()).ok().map(|d|d.as_secs()+1)
    })).unwrap_or(0).min(31_536_000) as i64*1000
}

pub(super) async fn call(provider:&Provider,j:&Job,body:Value,token:&str,
    secret:&str,signed:&[u8])->Outcome{
    lab_span!("dispatch");
    let start=match now(){Ok(t)=>t,Err(_)=>return Outcome::review("ERROR_CLOCK")};
    let lookup=if j.mr() { format!("{}-{}",j.clave,j.sequence) } else { j.clave.clone() };
    let key=lookup.clone();
    let bearer=token.to_owned();
    let phase=j.phase.clone();
    #[cfg(feature="lab-multi")]
    let (task_span,marker)=(crate::activation::enter("simulator.blocking"),crate::activation::Blocking::new());
    #[cfg(feature="lab-multi")]
    let started=marker.clone();
    let sent=tokio::task::spawn_blocking(move||{
        #[cfg(feature="lab-multi")]
        started.arrived();
        let form;
        let bytes;
        let action=match phase.as_str(){
            "TOKEN"=>{form=oauth(&body)?;tls::Action::Authenticate(&form)}
            "VALIDATE"|"QUERY"=>tls::Action::Query{key:&key,bearer:&bearer},
            "POST"=>{bytes=body.to_string();tls::Action::Submit{body:bytes.as_bytes(),bearer:&bearer}}
            _=>return Err("phase"),
        };
        // Only the reviewed HTTP actions are usable. No connect-only or proxy phase.
        if !matches!(action.label(),"POST_OAUTH_STAG"|"GET_STATUS_STAG"|"POST_FE_STAG"){
            return Err("action")
        }
        tls::send(&action)
    }).await;
    #[cfg(feature="lab-multi")]
    marker.began(task_span,"simulator.wait");
    let Ok(Ok(reply))=sent else{return j.ambiguous("ERROR_TRANSPORT",0)};
    if reply.curl!=0 || reply.connected_us<=0 || !reply.tls_ok(){return j.ambiguous("ERROR_TRANSPORT",0)}
    let delay=retry_delay(&reply);
    let mut outcome=match (j.phase.as_str(),reply.http){
        ("POST",_)=>{
            if ack(&reply,&lookup){
                let mut out=Outcome::next("QUERY","ACKNOWLEDGED");
                out.location=reply.headers.get("location").cloned();
                out
            } else {j.unknown("ERROR_UNCONFIRMED",delay)}
        }
        ("TOKEN",200) if reply.ok() && accept_token(provider,j,&reply,start,secret).is_ok()=>
            Outcome::next(&j.continuation,"AUTHENTICATED"),
        ("TOKEN",400|401|403)=>Outcome::review("ERROR_CREDENTIALS"),
        ("QUERY"|"VALIDATE",401) if !j.repeated_unauthorized=>j.renew("ERROR_TOKEN_EXPIRED"),
        ("QUERY"|"VALIDATE",401)=>Outcome::review("ERROR_AUTH_REJECTED"),
        (_ ,429)=>j.retry("ERROR_RATE_LIMIT",delay),
        (_ ,500..=599)=>j.retry("ERROR_PROVIDER",delay),
        ("VALIDATE",_) if prior(&reply,&lookup).is_ok()=>Outcome::next("POST","VALIDATED"),
        ("VALIDATE",200)=>{
            // The authority already knows this key. Never return to POST.
            j.unknown("ERROR_EXISTING_DOCUMENT",delay)
        }
        ("QUERY",400|404) if prior(&reply,&lookup).is_ok()=>j.retry("ERROR_NOT_FOUND",delay),
        ("QUERY",400|404)=>Outcome::review("ERROR_UNCORRELATED_STATUS"),
        ("QUERY",200)=>{
            let body:Value=serde_json::from_slice(&reply.body).unwrap_or_default();
            let mut out=j.decision_for(&body,true);
            if let Some(xml)=out.xml.as_deref(){
                let decision=if out.code=="ACCEPTED"{"1"}else{"3"};
                let verified=match pin(){
                    Ok(leaf)=>lab_probe!("dispatch.authority",op, signing::authority(signed,xml,&j.clave,decision,&leaf,j.mr().then_some(j.sequence.as_str())).await).ok()
                        .map(|warning|(leaf,warning)),
                    Err(_)=>None,
                };
                if let Some((leaf,warning))=verified{
                    out.authority=Some((leaf,warning,fingerprint(xml)));
                }else{
                    out=Outcome::review("ERROR_AUTHORITY_EVIDENCE");
                }
            }
            out
        }
        _=>Outcome::review("ERROR_PROVIDER_CONTRACT")
    };
    outcome.http=i32::try_from(reply.http).ok();
    outcome.delay=outcome.delay.max(delay);
    if j.phase!="TOKEN" {outcome.response_digest=Some(format!("{:x}",Sha256::digest(&reply.body)))}
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response(code:i64)->tls::Reply{
        tls::Reply{http:code,curl:0,verify:0,connected_us:1,handshake_us:2,wrote_http:true,headers:Default::default(),body:vec![]}
    }
    #[test]
    fn no_mismatched_absence_or_acknowledgment(){
        let mut r=response(400);
        let key="506000";
        r.headers.insert("x-error-cause".into(),format!("El comprobante [{key}] no ha sido recibido."));
        assert!(prior(&r,key).is_ok());
        assert!(prior(&r,"506001").is_err());
        r.body.push(b' ');
        assert!(prior(&r,key).is_err());
        r.http=404;
        assert!(prior(&r,key).is_err());
        r.headers.insert("x-error-cause".into(),format!("No existe el recurso con Clave = [{key}]"));
        assert!(prior(&r,key).is_ok());
        for code in [201,202]{
            let mut sent=response(code);
            assert!(ack(&sent,key));
            sent.headers.insert("location".into(),format!("{}/wrong",tls::API));
            assert!(!ack(&sent,key));
        }
    }
    #[test]
    fn fixed_target_and_expiration(){
        if cfg!(feature="lab"){assert_eq!(tls::API,"https://vt04-sim:8443/recepcion/v1/recepcion")}
        else {assert_eq!(tls::API,"https://api-sandbox.comprobanteselectronicos.go.cr/recepcion/v1/recepcion")}
        let t=Token{access_token:"example".into(),token_type:"Bearer".into(),expires_in:1};
        assert!(validate(&t,500,1499).is_ok());
        assert!(validate(&t,500,1500).is_err());
    }
}
