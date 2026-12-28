//! Run via tests/cl01_w3.py inside a private network-none Docker instance.
use super::*;
use std::{env,fs,os::unix::fs::MetadataExt,time::Duration};

fn fake() -> Job {
    Job {
        id:Uuid::new_v4(), version:1, correlation:Uuid::new_v4(), phase:"TOKEN".into(),
        continuation:"QUERY".into(), doc:Document{id:Uuid::new_v4(),tenant:Uuid::new_v4(),
            target:Target{company:Uuid::new_v4(),environment:Environment::Sandbox},kind:Kind::Invoice},
        clave:format!("506{}","8".repeat(47)), sequence:"1".repeat(20), token:0,
        repeated_unauthorized:false, actor:Uuid::new_v4(), owner:Uuid::new_v4(),
        policy:policy().unwrap(), attempt:1,posts:1,grants:0,review_limits:json!({}),
        acknowledged:true, uncertain:false, signed:Some("a".repeat(64)),
    }
}

#[test]
#[ignore = "isolated W3 profile processes"]
fn cl01_profile() {
    let expected=env::var("W3_EXPECT").unwrap();
    let result=Provider::new().is_ok() && permitted(Uuid::from_u128(6));
    assert_eq!(result,expected=="allowed");
    if result {
        let target=Target{company:Uuid::from_u128(6),environment:Environment::Production};
        assert!(!order_allowed(target,"INVOICE",&format!("sim-cobros-{}",Uuid::new_v4())));
    }
}

#[test]
#[ignore = "isolated W3 legacy simulator"]
fn cl01_legacy_mode() {
    assert!(!secure());
    let p=Provider::new().unwrap();
    let mut j=fake();
    j.token=j.version;
    // Simulate a previous TLS token left in the same directory at restart.
    p.write(&j,&json!({"scope":"prior-mode","expires":1,"token":"fixture"}).to_string()).unwrap();
    let reused=p.token(&j,"fixture").is_some();
    p.discard(&j,j.version);
    assert!(!reused,"A TLS envelope must not be used as an HTTP bearer");
    p.write(&j,"synthetic-worker-token").unwrap();
    assert!(p.token(&j,"fixture").is_some());
    p.discard(&j,j.version);
}

#[tokio::test]
#[ignore = "isolated W3 TLS test"]
async fn cl01_wrong_trust() {
    let j=fake();
    let p=Provider::new().unwrap();
    let out=https::call(&p,&j,json!({"username":"sample","password":"sample"}),"","fixture",b"").await;
    assert_eq!(out.code, "ERROR_TRANSPORT");
    assert!(out.http.is_none());
    let mut send=fake();
    send.phase="POST".into();
    let out=https::call(&p,&send,json!({"probe":"synthetic"}),"probe-token","fixture",b"").await;
    assert_eq!((out.code,out.next.as_str()), ("ERROR_TRANSPORT","QUERY"));
}

#[tokio::test]
#[ignore = "isolated W3 TLS test"]
async fn cl01_isolation() {
    let mut j=fake();
    let provider=Provider::new().unwrap();
    let other=Provider::new().unwrap();
    let auth=json!({"username":"sample","password":"sample"});
    let secret=auth.to_string();
    let first=https::call(&provider,&j,auth.clone(),"",&secret,b"").await;
    assert_eq!(first.code,"AUTHENTICATED");
    j.token=j.version;
    let prior=provider.token(&j,&secret).unwrap();
    let dir=env::var("BILLING_TOKEN_DIR").unwrap();
    let path=std::path::Path::new(&dir).join(format!("{}-{}", j.id,j.token));
    assert_eq!(fs::metadata(&path).unwrap().mode()&0o777,0o600);
    assert!(fs::read_dir(env::var("LOCAL_STORAGE_PATH").unwrap()).unwrap().next().is_none());
    assert!(other.token(&j,&secret).is_some());
    assert!(other.token(&j,"rotated").is_none());
    let initial = j.doc;
    j.doc.tenant=Uuid::new_v4();
    assert!(provider.token(&j,&secret).is_none());
    j.doc=initial;
    j.doc.target.company=Uuid::new_v4();
    assert!(provider.token(&j,&secret).is_none());
    j.doc=initial;
    j.doc.target.environment=Environment::Production;
    let cross_environment=provider.token(&j,&secret).is_some();
    j.doc=initial;
    let original=j.id;
    j.id=Uuid::new_v4();
    assert!(other.token(&j,&secret).is_none());
    j.id=original;
    j.clave.push('0');
    assert!(other.token(&j,&secret).is_none());
    j.clave.pop();
    assert!(other.write(&j,"late").is_err());
    assert!(other.token(&j,&secret).as_ref()==Some(&prior));
    // Both processes see the same expiration boundary; the winner of the
    // already separate queue claim is the sole caller of TOKEN below.
    tokio::time::sleep(Duration::from_millis(2100)).await;
    std::thread::scope(|threads| {
        for p in [&other,&provider] {
            let job=&j;
            let raw=&secret;
            threads.spawn(move || assert!(p.token(job,raw).is_none()));
        }
    });
    j.version=3;
    assert_eq!(https::call(&other,&j,auth.clone(),"",&secret,b"").await.code,"AUTHENTICATED");
    j.token=3;
    let current=provider.token(&j,&secret).unwrap();
    assert!(current!=prior);
    j.version=2;
    provider.write(&j,"late-version").unwrap();
    assert!(provider.token(&j,&secret).as_ref()==Some(&current));
    provider.discard(&j,1);
    provider.discard(&j,2);
    j.version=4;
    j.phase="QUERY".into();
    let unauthorized=https::call(&provider,&j,Value::Null,&current,&secret,b"").await;
    assert_eq!((unauthorized.code,unauthorized.next.as_str()),("ERROR_TOKEN_EXPIRED","TOKEN"));
    j.version=5;
    j.phase="TOKEN".into();
    let renewed=https::call(&other,&j,auth.clone(),"",&secret,b"").await;
    assert_eq!((renewed.code,renewed.next.as_str()),("AUTHENTICATED","QUERY"));
    provider.discard(&j,j.token);
    j.token=5;
    j.version=6;
    j.repeated_unauthorized=true;
    j.phase="QUERY".into();
    let latest=provider.token(&j,&secret).unwrap();
    let denied=https::call(&provider,&j,Value::Null,&latest,&secret,b"").await;
    assert_eq!((denied.code,denied.next.as_str()),("ERROR_AUTH_REJECTED",""));
    provider.discard(&j,j.token);
    assert!(!cross_environment,"environment was not included in cache validation");
}

#[tokio::test]
#[ignore = "isolated W3 TLS limits"]
async fn cl01_limits() {
    let mut j=fake();
    let provider=Provider::new().unwrap();
    let auth=json!({"username":"sample","password":"sample"});
    let raw=auth.to_string();
    for (index,code) in ["AUTHENTICATED","ERROR_TRANSPORT","ERROR_PROVIDER_CONTRACT","ERROR_TRANSPORT"].iter().enumerate() {
        j.version+=1;
        let started=Instant::now();
        let result=https::call(&provider,&j,auth.clone(),"",&raw,b"").await;
        assert_eq!(&result.code,code);
        if index==3 {assert!((24..=32).contains(&started.elapsed().as_secs()));}
        j.token=j.version;
        assert_eq!(provider.token(&j,&raw).is_some(),index==0);
        provider.discard(&j,j.token);
    }
}

#[tokio::test]
#[ignore = "isolated W3 legacy simulator"]
async fn cl01_legacy_401() {
    assert!(!secure());
    let p=Provider::new().unwrap();
    let mut j=fake();
    j.phase="QUERY".into();
    for repeated in [false,true] {
        j.repeated_unauthorized=repeated;
        let out=p.call(&j,Value::Null,"synthetic-worker-token").await;
        assert_eq!(out.code,if repeated {"ERROR_AUTH_REJECTED"} else {"ERROR_TOKEN_EXPIRED"});
        assert_eq!(out.next,if repeated {""} else {"TOKEN"});
    }
}

#[test]
#[ignore = "run each profile in a separate process via tests/cl01_w3_r1.py"]
fn cl01_r1_guard() {
    let expected = env::var("W3_EXPECT").unwrap() == "allowed";
    let company = uuid(&env::var("BILLING_STAG_ALLOWED_COMPANY_ID").unwrap()).unwrap();
    let target = Target { company, environment: Environment::Sandbox };
    let id = Uuid::new_v4();
    let order = format!("sim-cobros-{id}");
    let started = Provider::new().is_ok() && permitted(company);
    assert_eq!(started, expected);
    assert_eq!(order_allowed(target, "INVOICE", &order), expected);
    assert_eq!(cash_preparation(target, "INVOICE", &format!("cash-sale-{id}")), expected);
    for prefix in ["cash-sale-", "cobros-", "sim-te-", "legacy-"] {
        assert!(!order_allowed(target, "INVOICE", &format!("{prefix}{id}")));
    }
    assert!(!order_allowed(Target { company: Uuid::new_v4(), ..target }, "INVOICE", &order));
    assert!(!order_allowed(Target { environment: Environment::Production, ..target }, "INVOICE", &order));
}

#[test]
#[ignore = "isolated queue policy snapshot"]
fn cl01_r1_age() {
    let ok = env::var("W3_EXPECT").unwrap() == "allowed";
    let snapshot = policy();
    assert_eq!(snapshot.is_ok(), ok);
    if let Ok(p) = snapshot {
        assert_eq!(p["AGE"], env::var("BILLING_QUEUE_AGE").unwrap().parse::<i32>().unwrap());
        assert_eq!(p["single"], true);
    }
}

#[test]
#[ignore = "isolated single-post policy"]
fn cl01_r1_uncertain() {
    let mut j = fake();
    j.phase = "POST".into();
    assert!(j.single());
    for outcome in [
        j.ambiguous("ERROR_TRANSPORT", 0),
        j.retry("ERROR_PROVIDER", 0),
        j.unknown("ERROR_UNCONFIRMED", 0),
    ] {
        assert_eq!(outcome.next, "QUERY");
        assert!(outcome.authority.is_none());
    }
    j.phase = "QUERY".into();
    for status in ["aceptado", "rechazado"] {
        let absent = j.decision(&json!({"clave": j.clave, "ind-estado": status}));
        assert_eq!((absent.code, absent.next.as_str()), ("ERROR_EVIDENCE", ""));
        let alien = j.decision(&json!({"clave": "other", "ind-estado": status}));
        assert_eq!((alien.code, alien.next.as_str()), ("ERROR_IDENTITY", ""));
    }
}

#[tokio::test]
#[ignore = "network-none TLS witnesses via tests/cl01_w3_r1.py"]
async fn cl01_r1_fixed() {
    let p = Provider::new().unwrap();
    let mut j = fake();
    j.doc.target.company = uuid(&env::var("BILLING_STAG_ALLOWED_COMPANY_ID").unwrap()).unwrap();
    assert!(permitted(j.doc.target.company));
    for invalid in [
        json!({}), json!({"username":" ", "password":"sample"}),
        json!({"username":"sample\n", "password":"sample"}),
        json!({"username":"sample", "password":""}),
        json!({"username":"x".repeat(4097), "password":"sample"}),
    ] {
        let out = https::call(&p, &j, invalid, "", "fixture", b"").await;
        assert_eq!(out.code, "ERROR_TRANSPORT");
        assert!(out.http.is_none());
    }
    let destinations = [
        "https://vt04-prohibited:8444/production",
        "https://vt04-sim:8443/auth/realms/alien/protocol/openid-connect/token",
        "https://127.0.0.1:8445/direct",
    ];
    for url in destinations {
        j.version += 1;
        let body = json!({"username":"sample", "password":"sample", "url":url,
            "tokenUrl":url, "realm":"alien", "client_id":"alien", "endpoint":url});
        let out = https::call(&p, &j, body, "", "fixture", b"").await;
        assert_eq!((out.http, out.code, out.next.as_str()), (Some(307), "ERROR_PROVIDER_CONTRACT", ""));
    }
    j.version += 1;
    let valid = json!({"username":"sample", "password":"sample"});
    let ok = https::call(&p, &j, valid, "", "fixture", b"").await;
    assert_eq!((ok.code, ok.next.as_str()), ("AUTHENTICATED", "QUERY"));
    j.token = j.version;
    let bearer = p.token(&j, "fixture").unwrap();
    j.phase = "QUERY".into();
    for url in destinations {
        j.version += 1;
        let out = https::call(&p, &j, json!({"url":url, "endpoint":url}), &bearer, "fixture", b"").await;
        assert_eq!((out.http, out.code, out.next.as_str()), (Some(307), "ERROR_PROVIDER_CONTRACT", ""));
    }
    j.version += 1;
    let out = https::call(&p, &j, Value::Null, &bearer, "fixture", b"").await;
    assert_eq!((out.http, out.code, out.next.as_str()), (Some(200), "PROCESSING", "QUERY"));
    p.discard(&j, j.token);
}

#[test]
fn cl02_receiver_envelope_matches_signed_context() {
    for (kind,code) in [(Kind::Accept,"05"),(Kind::Partial,"06"),(Kind::Reject,"07")] {
        let mut j=fake();
        j.signed=None;
        j.phase="QUERY".into();
        j.doc.kind=kind;
        j.sequence=format!("00100006{code}0000000001");
        let body=json!({"clave":j.clave,"fecha":"2026-12-27T20:40:56-06:00","ind-estado":"procesando"});
        assert_eq!(j.decision_for(&body,true).code,"PROCESSING");
        assert_eq!(j.decision(&body).code,"ERROR_IDENTITY");
        let mut full=body.clone();
        full["companyId"]=json!(j.doc.target.company.to_string());
        full["consecutivoReceptor"]=json!(j.sequence);
        assert_eq!(j.decision_for(&full,true).code,"PROCESSING");
        for key in ["companyId","consecutivoReceptor","consecutivo-receptor","numeroConsecutivoReceptor","clave"] {
            let mut foreign=full.clone();
            foreign[key]=json!("other");
            assert_eq!(j.decision_for(&foreign,true).code,"ERROR_IDENTITY");
        }
        for status in ["aceptado","rechazado"] {
            let mut terminal=body.clone();
            terminal["ind-estado"]=json!(status);
            assert_eq!(j.decision_for(&terminal,true).code,"ERROR_EVIDENCE");
        }
        for invalid in ["","2026-12-28T10:10:10","n/a"] {
            let mut bad=body.clone();
            bad["fecha"]=json!(invalid);
            assert_eq!(j.decision_for(&bad,true).code,"ERROR_PROVIDER_CONTRACT");
        }
    }
}
