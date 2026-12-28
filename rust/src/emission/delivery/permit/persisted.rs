//! Run only through tests/cl02_setup.ps1. One disposable transaction per
//! command, no listener, HTTP client, signer process or running worker.
use super::*;
use crate::emission::{document as sales,receiver};
use sqlx::postgres::{PgConnectOptions,PgPoolOptions};

async fn repeat(db:&mut PgConnection,scope:&Scope<'_>,headers:&HeaderMap,command:&Value)->Result<String>{
    let (response,key)=if matches!(scope.op,Operation::Respond{..}){
        (receiver::create(db,scope,headers,command).await?,"operationId")
    } else {
        (sales::create(db,scope,headers,command).await?,"id")
    };
    Ok(text(&response.1,key)?.to_owned())
}

#[tokio::test]
#[ignore="requires disposable, socket-only fixture and synthetic operator permit"]
async fn cl02_r1_persisted() {
    assert!(std::path::Path::new("/.dockerenv").is_file());
    assert_eq!(std::fs::read_dir("/sys/class/net").unwrap().count(),1);
    let opts=PgConnectOptions::new().socket("/var/run/postgresql").username("vt06").database("vt06");
    let pool=PgPoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
    let mut tx=pool.begin().await.unwrap();
    let db=&mut *tx;
    let (tenant,company,actor,point,cert):(Uuid,Uuid,Uuid,Uuid,Uuid)=sqlx::query_as(
        "SELECT k.tenant_id,p.company_id,k.id,p.id,s.id FROM api_keys k JOIN fiscal_issuance_points p ON p.tenant_id=k.tenant_id
         JOIN fiscal_signing_certificates s ON s.company_id=p.company_id AND s.status='ACTIVE'
         WHERE current_database()='vt06' AND current_user='vt06' AND inet_server_addr() IS NULL
           AND NOT EXISTS(SELECT FROM fiscal_documents) AND NOT EXISTS(SELECT FROM receiver_messages)")
        .fetch_one(&mut *db).await.unwrap();
    let target=Target{company,environment:Environment::Sandbox};
    let (mut a,grant)=read().unwrap();
    let op=kind(&a.kind).unwrap().operation("fixture");
    let mut scope=Scope{tenant,actor,target,op,correlation:Uuid::new_v4()};
    let mr=matches!(op,Operation::Respond{..});
    let mut headers=HeaderMap::new();
    headers.insert("idempotency-key",a.order.parse().unwrap());
    let body:Value=serde_json::from_str(&env::var("CL02_BODY").unwrap()).unwrap();
    let mut id=Uuid::new_v4();
    let invoice=format!("506{}01{}","0".repeat(26),"0".repeat(19));
    let note=matches!(op,Operation::CreditNote|Operation::DebitNote);
    if mr {
        let sequence=format!("00100006{}0000000001",a.variant);
        let expected=json!({"body":body,"invoice":invoice,"point":point.to_string(),"number":sequence,"tax":"0","total":"113"});
        sqlx::query("INSERT INTO receiver_messages(id,tenant_id,company_id,environment,api_key_id,issuance_point_id,
             invoice_key,receiver_sequence,decision,authorization_id,reason,order_body,total,tax,request_hash)
             VALUES($1,$2,$3,'SANDBOX',$4,$5,$6,$7,$8::jsonb->>'decision','test',$8->>'reason',$8,113,0,$9)")
            .bind(id).bind(tenant).bind(company).bind(actor).bind(point).bind(&invoice).bind(&sequence)
            .bind(&body).bind(&a.request_sha256).execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO receiver_message_keys VALUES($1,$2,'SANDBOX',$3,$4)")
            .bind(tenant).bind(company).bind(uuid(a.order.strip_prefix("rust-mr-").unwrap()).unwrap()).bind(id)
            .execute(&mut *db).await.unwrap();
        bind(db,&scope,id,&body,expected).await.unwrap();
    } else if note {
        // Accepted supplier for this local projection. No NC/ND issuance.
        let number=format!("00100006{}0000000001",if a.kind=="CREDIT_NOTE" {"03"}else{"02"});
        let key=format!("506{}{}{}","0".repeat(18),number,"1".repeat(9));
        let source=uuid(text(&body,"sourceDocumentId").unwrap()).unwrap();
        let issuer=json!({"identificationNumber":"199990001"});
        let base=json!({"lines":body["lines"],"currency":"CRC","saleCondition":"01","exchangeRate":"1",
          "paymentMethod":"01","receiver":{"name":"Synthetic"}});
        let reference=json!({"documentTypeCode":"01","adjustment":a.variant,"clave":invoice,"code":body["referenceCode"],
          "reason":body["referenceReason"],"issueDate":"2026-01-01T00:00:00Z"});
        let totals=json!({"totalAmount":"113"});
        let date="2026-01-02T00:00:00Z";
        let expected=json!({"issuer":issuer,"body":base,"totals":totals,"reference":reference,"source":source.to_string(),
            "point":point.to_string(),"clave":key,"number":number,"date":date});
        for is_note in [false,true] {
            sqlx::query(r#"INSERT INTO fiscal_documents(id,tenant_id,company_id,environment,type,issuance_point_id,
              branch_code,terminal_code,sequence_value,consecutive,clave,security_code,issue_date,issuer_snapshot,
              receiver_snapshot,currency,exchange_rate,sale_condition,payment_method,lines,totals,
              idempotency_key,request_hash,source_fiscal_document_id,reference_snapshot,updated_at)
              VALUES($1,$2,$3,'SANDBOX',$4::text::"FiscalDocumentType",$5,'001','00006',1,$6,$7,'11111111',
              $8::text::timestamptz AT TIME ZONE 'UTC',$9,$10::jsonb->'receiver','CRC',1,'01','01',$10->'lines',$11,
              $12,$13,$14,$15,now())"#)
                .bind(if is_note{id}else{source}).bind(tenant).bind(company)
                .bind(if is_note{a.kind.as_str()}else{"INVOICE"}).bind(point)
                .bind(if is_note{number.as_str()}else{"00100006010000000001"})
                .bind(if is_note{&key}else{&invoice}).bind(if is_note{date}else{"2026-01-01T00:00:00Z"})
                .bind(&issuer).bind(&base).bind(&totals).bind(is_note.then_some(&a.order))
                .bind(is_note.then_some(&a.request_sha256)).bind(is_note.then_some(source)).bind(is_note.then_some(&reference))
                .execute(&mut *db).await.unwrap();
        }
        sqlx::query("UPDATE fiscal_documents SET status='ACCEPTED' WHERE id=$1").bind(source).execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO fiscal_idempotency_keys(id,tenant_id,company_id,key,api_key_id,operation,request_hash,status,fiscal_document_id,updated_at)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,'COMPLETED',$7,now())")
            .bind(tenant).bind(company).bind(&a.order).bind(actor).bind(&a.operation).bind(&a.request_sha256).bind(id)
            .execute(&mut *db).await.unwrap();
        bind(db,&scope,id,&body,expected).await.unwrap();
    } else {
        id=uuid(&repeat(db,&scope,&headers,&body).await.unwrap()).unwrap();
    }
    assert_eq!(repeat(db,&scope,&headers,&body).await.unwrap(),id.to_string());
    let other:Uuid=sqlx::query_scalar("INSERT INTO api_keys(id,tenant_id,name,environment,key_prefix,key_hash,scopes,updated_at)
        SELECT gen_random_uuid(),tenant_id,'other','TEST','ffffffffffff','unused',scopes,now() FROM api_keys RETURNING id")
        .fetch_one(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO api_key_companies(api_key_id,company_id) VALUES ($1,$2)")
        .bind(other).bind(company).execute(&mut *db).await.unwrap();
    scope.actor=other;
    assert!(repeat(db,&scope,&headers,&body).await.is_err());
    scope.actor=actor;
    let mut changed=body.clone();
    if mr {changed["reason"]=json!("another reason")} else {changed["lines"][0]["description"]=json!("another line")}
    assert!(repeat(db,&scope,&headers,&changed).await.is_err());
    let original=a.expires_at;
    a.expires_at=now();
    assert!(check(db,id,actor,mr,&a,&grant,None).await.is_err());
    a.expires_at=original+1;
    assert!(check(db,id,actor,mr,&a,&grant,None).await.is_err());
    a.expires_at=original;
    let mutations=if mr {
        vec!["UPDATE receiver_messages SET order_body=order_body||'{\"invoiceXmlBase64\":\"other\"}' WHERE id=$1",
            "UPDATE receiver_messages SET order_body=order_body||'{\"decision\":\"OTHER\"}' WHERE id=$1",
            "UPDATE receiver_messages SET invoice_key=overlay(invoice_key placing '1' from 20) WHERE id=$1",
            "UPDATE receiver_messages SET tax=1 WHERE id=$1"]
    } else {
        let mut v=vec!["UPDATE fiscal_documents SET lines=jsonb_set(lines,'{0,description}',to_jsonb('other'::text)) WHERE id=$1",
            "UPDATE fiscal_documents SET issuer_snapshot='{}' WHERE id=$1",
            "UPDATE fiscal_documents SET receiver_snapshot='{}' WHERE id=$1",
            "UPDATE fiscal_documents SET totals=totals||'{\"totalAmount\":\"114\"}' WHERE id=$1",
            "UPDATE fiscal_documents SET clave=overlay(clave placing '88888888' from 43) WHERE id=$1"];
        if note { v.push("UPDATE fiscal_documents SET reference_snapshot=reference_snapshot||'{\"code\":\"00\"}' WHERE id=$1"); }
        v
    };
    for sql in mutations {
        sqlx::query("SAVEPOINT fixture").execute(&mut *db).await.unwrap();
        sqlx::query(sql).bind(id).execute(&mut *db).await.unwrap();
        assert!(repeat(db,&scope,&headers,&body).await.is_err(),"{sql}");
        sqlx::query("ROLLBACK TO SAVEPOINT fixture").execute(&mut *db).await.unwrap();
        document(db,id,actor,mr).await.unwrap();
    }
    // Synthetic bytes for the integrity boundary, never treated as a real signature.
    let file=format!("{id}.xml");
    let path=std::path::Path::new("/tmp").join(&file);
    let mut signed=signing::Signed {certificate:cert,bytes:b"<test/>".to_vec(),digest:"0".repeat(64)};
    assert!(signature(db,id,&signed,true).await.is_err());
    signed.digest=format!("{:x}",Sha256::digest(&signed.bytes));
    std::fs::write(&path,&signed.bytes).unwrap();
    if mr {
        sqlx::query("INSERT INTO receiver_artifacts(id,tenant_id,company_id,environment,message_id,kind,storage_key,
                sha256,size_bytes,signing_certificate_id,unsigned_xml_storage_key,unsigned_xml_sha256)
              SELECT gen_random_uuid(),tenant_id,company_id,environment,id,'SIGNED_XML',$2,$3,7,$4,'unsigned.xml',repeat('0',64)
              FROM receiver_messages WHERE id=$1")
            .bind(id).bind(&file).bind(&signed.digest).bind(cert).execute(&mut *db).await.unwrap();
    } else {
        sqlx::query("INSERT INTO fiscal_artifacts(id,tenant_id,company_id,fiscal_document_id,type,storage_key,sha256,content_type,size_bytes)
              SELECT gen_random_uuid(),tenant_id,company_id,id,'SIGNED_XML',$2,$3,'application/xml',7 FROM fiscal_documents WHERE id=$1")
            .bind(id).bind(&file).bind(&signed.digest).execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO fiscal_xml_artifacts(id,tenant_id,company_id,fiscal_document_id,environment,document_type,
            schema_version,xml_profile_version,signed_xml_storage_key,signed_xml_sha256,xsd_validation_status,signature_verified_at,signing_certificate_id,updated_at)
            SELECT gen_random_uuid(),tenant_id,company_id,id,environment,type,'v4.4','serializer-v1',$2,$3,'VALID',now(),$4,now()
            FROM fiscal_documents WHERE id=$1")
            .bind(id).bind(&file).bind(&signed.digest).bind(cert).execute(&mut *db).await.unwrap();
    }
    assert!(document(db,id,actor,mr).await.is_err());
    signature(db,id,&signed,true).await.unwrap();
    assert_eq!(repeat(db,&scope,&headers,&body).await.unwrap(),id.to_string());
    if a.variant=="05" {
        // Fixture for a consumed POST. No network request or second admission.
        let job_id=Uuid::new_v4();
        sqlx::query("INSERT INTO fiscal_jobs(id,receiver_message_id,phase,continuation,correlation_id,actor_id,policy,post_count)
          VALUES($1,$2,'QUERY','QUERY',gen_random_uuid(),$3,$4,1)")
          .bind(job_id).bind(id).bind(actor).bind(policy().unwrap()).execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO fiscal_tls_orders(job_id,receiver_message_id,receiver_sequence,tenant_id,company_id,route,
           idempotency_key,clave,signed_sha256,validated_at)
           SELECT $2,id,receiver_sequence,tenant_id,company_id,'STAG',$3,invoice_key,$4,clock_timestamp()
           FROM receiver_messages WHERE id=$1")
          .bind(id).bind(job_id).bind(&a.order).bind(&signed.digest).execute(&mut *db).await.unwrap();
        job(db,job_id,id,actor,true).await.unwrap();
        sqlx::query("UPDATE fiscal_tls_orders SET signed_sha256=repeat('0',64) WHERE job_id=$1")
          .bind(job_id).execute(&mut *db).await.unwrap();
        assert!(job(db,job_id,id,actor,true).await.is_err());
        sqlx::query("UPDATE fiscal_tls_orders SET signed_sha256=$2 WHERE job_id=$1")
          .bind(job_id).bind(&signed.digest).execute(&mut *db).await.unwrap();
        sqlx::query("UPDATE fiscal_jobs SET phase='PREPARE_MR',post_count=0 WHERE id=$1")
          .bind(job_id).execute(&mut *db).await.unwrap();
        let pending=path.with_extension("pending");
        std::fs::rename(&path,&pending).unwrap();
        job(db,job_id,id,actor,true).await.unwrap();
        assert!(document(db,id,actor,true).await.is_err());
        std::fs::rename(&pending,&path).unwrap();
        sqlx::query("UPDATE fiscal_jobs SET phase='QUERY',post_count=1 WHERE id=$1")
          .bind(job_id).execute(&mut *db).await.unwrap();
        // Test the elapsed window by advancing only the fixture's timestamps.
        sqlx::query("UPDATE audit_logs SET metadata=metadata||jsonb_build_object('validFrom',$2::bigint-100,'expiresAt',$2::bigint)
          WHERE resource=$1 AND action='fiscal-order.bound'").bind(id.to_string()).bind(a.valid_from)
          .execute(&mut *db).await.unwrap();
        assert!(check(db,id,actor,true,&a,&grant,None).await.is_err());
        a.query_only=true;
        assert!(check(db,id,actor,true,&a,&grant,None).await.is_err());
        sqlx::query("UPDATE fiscal_tls_orders SET post_reserved_at=clock_timestamp(),post_lease=1 WHERE job_id=$1")
          .bind(job_id).execute(&mut *db).await.unwrap();
        check(db,id,actor,true,&a,&grant,None).await.unwrap();
        sqlx::query("UPDATE fiscal_jobs SET phase='POST',continuation='POST' WHERE id=$1")
          .bind(job_id).execute(&mut *db).await.unwrap();
        assert!(check(db,id,actor,true,&a,&grant,None).await.is_err());
        sqlx::query("UPDATE fiscal_jobs SET phase='TOKEN',continuation='QUERY' WHERE id=$1")
          .bind(job_id).execute(&mut *db).await.unwrap();
        check(db,id,actor,true,&a,&grant,None).await.unwrap();
        sqlx::query("UPDATE audit_logs SET metadata=metadata||jsonb_build_object('validFrom',$2::bigint,'expiresAt',$3::bigint)
          WHERE resource=$1 AND action='fiscal-order.bound'").bind(id.to_string()).bind(a.valid_from)
          .bind(original).execute(&mut *db).await.unwrap();
        document(db,id,actor,true).await.unwrap();
    }
    std::fs::write(&path,b"<swap/>").unwrap();
    assert!(repeat(db,&scope,&headers,&body).await.is_err());
    let replacement=format!("{:x}",Sha256::digest(b"<swap/>"));
    let replace=if mr {"UPDATE receiver_artifacts SET sha256=$2 WHERE message_id=$1"}
        else {"UPDATE fiscal_artifacts SET sha256=$2 WHERE fiscal_document_id=$1"};
    sqlx::query(replace).bind(id).bind(&replacement).execute(&mut *db).await.unwrap();
    if !mr {
        sqlx::query("UPDATE fiscal_xml_artifacts SET signed_xml_sha256=$2 WHERE fiscal_document_id=$1")
            .bind(id).bind(&replacement).execute(&mut *db).await.unwrap();
    }
    assert!(repeat(db,&scope,&headers,&body).await.is_err());
    let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT
         (SELECT count(*) FROM fiscal_idempotency_keys)+(SELECT count(*) FROM receiver_message_keys),
         (SELECT count(*) FROM audit_logs WHERE action='fiscal-order.bound'),
         (SELECT count(*) FROM audit_logs WHERE action='fiscal-order.signed'),(SELECT count(*) FROM fiscal_attempts)")
         .fetch_one(&mut *db).await.unwrap();
    assert_eq!(counts,(1,1,1,0));
    tx.rollback().await.unwrap();
}
