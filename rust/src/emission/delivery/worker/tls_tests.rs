//! A private Docker loopback fixture starts this single test explicitly.
use super::*;
#[tokio::test]
#[ignore = "requires tests/vt04_tls.py, isolated TLS trust store and no egress"]
async fn vt04_permanent_adapter() {
    assert_eq!(std::env::var("BILLING_TRANSPORT").unwrap(),"SIMULATOR_TLS");
    let provider=Provider::new().unwrap();
    let mut j=Job{
        id:Uuid::new_v4(), version:1, correlation:Uuid::new_v4(), phase:"TOKEN".into(),
        continuation:"VALIDATE".into(), doc:Document{id:Uuid::new_v4(),tenant:Uuid::new_v4(),
            target:Target{company:Uuid::new_v4(),environment:Environment::Sandbox},kind:Kind::Invoice},
        clave:format!("506{}","8".repeat(47)),sequence:"1".repeat(20),token:0,
        repeated_unauthorized:false,actor:Uuid::new_v4(),owner:Uuid::new_v4(),policy:policy().unwrap(),
        attempt:1,posts:0,grants:0,review_limits:json!({}),acknowledged:false,uncertain:false,
        signed:Some("a".repeat(64))
    };
    let body=json!({"username":"synthetic","password":"a&b"});
    let raw=body.to_string();
    let token=https::call(&provider,&j,body.clone(),"",&raw,b"").await;
    assert_eq!(token.code,"AUTHENTICATED");
    j.token=j.version;
    let bearer=provider.token(&j,&raw).unwrap();
    assert!(provider.token(&j,"changed").is_none());
    let original=j.doc.tenant;
    j.doc.tenant=Uuid::new_v4();
    assert!(provider.token(&j,&raw).is_none());
    j.doc.tenant=original;
    let mut prior=String::new();
    for (phase,expected,code) in [
        ("VALIDATE","POST","VALIDATED"),
        ("POST","QUERY","ERROR_UNCONFIRMED"),
        ("QUERY","TOKEN","ERROR_TOKEN_EXPIRED"),
        ("TOKEN","QUERY","AUTHENTICATED"),
        ("QUERY","","ERROR_AUTH_REJECTED"),
        ("QUERY","QUERY","ERROR_NOT_FOUND"),
        ("QUERY","","ERROR_UNCORRELATED_STATUS"),
        ("QUERY","","ERROR_IDENTITY"),
        ("QUERY","","ERROR_EVIDENCE"),
        ("TOKEN","","ERROR_PROVIDER_CONTRACT"),
    ] {
        j.version+=1;
        j.phase=phase.into();
        j.continuation="QUERY".into();
        j.repeated_unauthorized=prior=="AUTHENTICATED";
        let packet=match phase {
            "TOKEN"=>body.clone(),
            "POST"=>json!({"clave":j.clave}),
            _=>Value::Null
        };
        let saved=provider.token(&j,&raw).unwrap();
        let out=https::call(&provider,&j,packet,&saved,&raw,b"").await;
        assert_eq!(out.code,code);
        assert_eq!(out.next,expected);
        if code=="AUTHENTICATED"{
            provider.discard(&j,j.token);
            assert!(provider.token(&j,&raw).is_none());
            j.token=j.version;
            assert_ne!(provider.token(&j,&raw).unwrap(),bearer);
        }
        prior=out.code.to_owned();
    }
    provider.discard(&j,j.token);
}
