//! Only the explicit FE route in the synthetic clone can construct a command.
//! Each subsequent operation must reacquire ownership. No v1 fallback.
use super::*;
use crate::access::invoice_lab::{self, Resolution};

const HASH_VERSION: &str = "billing-rust.fe.v1";
fn denied() -> Denied { Denied::new(403, "FISCAL_ISSUANCE_BLOCKED") }

mod ownership;
pub(super) use ownership::{Owner, Purpose};

// The complete FE response is returned on both create and replay. Require
// explicit read rights too. F1 already holds the actor and grant row locks.
async fn own_projection(db: &mut PgConnection, scope: &Resolution) -> Result<()> {
    let allowed:bool=lab_probe!("scope.projection",fetch_one, sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM billing_lab_grants g
         JOIN api_keys k ON k.id=g.actor AND k.tenant_id=g.tenant_id
         WHERE g.actor=$1 AND g.tenant_id=$2 AND g.company_id=$3 AND g.association_id=$4
           AND g.environment='SANDBOX' AND g.version=$5 AND 'read_own'=ANY(g.operations)
           AND 'invoices:read'=ANY(k.scopes))")
        .bind(scope.actor).bind(scope.tenant).bind(scope.company).bind(scope.association)
        .bind(scope.version).fetch_one(db).await)?;
    if !allowed { return Err(denied()); }
    Ok(())
}

pub(super) async fn handle(
    pool: &PgPool, headers: &HeaderMap, target: Target, order: &Value,
    point: Option<&str>, correlation: Uuid,
) -> Result<Reply> {
lab_span!("http.create");
    let proof = auth::InvoiceApplicant::verify(headers,pool).await;
    let mut tx=lab_probe!("begin.create",op, pool.begin().await)?;
    let mut event=Event::new();
    let resolution=match &proof {
        Ok(proof) => {
            event.actor=Some(proof.id());
            match invoice_lab::resolve(&mut tx,proof,target,point).await {
                Ok(bound) => {
                    event.tenant=Some(bound.tenant);
                    own_projection(&mut tx,&bound).await.map(|_| bound)
                }
                Err(error) => Err(error),
            }
        },
        Err(e) => Err(Denied::new(e.status().as_u16(),e.code)),
    };
    let decision=match &resolution {
        Ok(bound) => Ok(Allowed{actor:bound.actor,tenant:bound.tenant,readiness:None}),
        Err(e) => Err(Denied::new(e.status,&e.code)),
    };
    event.record(&mut tx,target,Operation::Invoice,&decision).await?;
    let bound=match resolution {
        Err(e) => { lab_probe!("commit.denied",op, tx.commit().await)?; return Err(e); }
        Ok(bound) => bound,
    };
    let proof=proof.map_err(|_|denied())?;
    let scope=Scope{actor:bound.actor,tenant:bound.tenant,target,op:Operation::Invoice,correlation};
    // The company's FOR UPDATE lock covers the read/allocate/record interval.
    // Failure after allocation rolls back the series and document together.
    let result=document::create_order(&mut tx,&scope,headers,order,Some(&bound)).await;
    if result.is_ok() {
        invoice_lab::revalidate(&mut tx,&proof,target,point,&bound).await?;
        lab_probe!("commit.create",op, tx.commit().await)?;
    } else if matches!(&result,Err(e) if e.readiness.is_some()) {
        // Readiness fails before assignment. Keep its security event only.
        lab_probe!("commit.declined",op, tx.commit().await)?;
    } else {
        lab_probe!("rollback.create",op, tx.rollback().await)?;
    }
    result
}

pub(super) async fn existing(
    db:&mut PgConnection, scope:&Scope<'_>, bound:&Resolution, key:&str, hash:&str,
) -> Result<Option<Value>> {
    if scope.actor!=bound.actor || scope.company()!=bound.company || scope.tenant!=bound.tenant
        || !matches!(scope.op,Operation::Invoice)
        || !matches!(scope.target.environment,Environment::Sandbox) {
        return Err(denied());
    }
    let row=lab_probe!("scope.existing",fetch_optional, sqlx::query(
        "SELECT k.state,k.request_hash_version,k.request_hash,d.id,d.issuance_point_id
           FROM fiscal_idempotency_keys_v2 k
           LEFT JOIN fiscal_documents d ON d.id=k.fiscal_document_id AND d.tenant_id=k.tenant_id
             AND d.environment=k.environment AND d.origin_association_id=k.association_id
             AND d.origin_consumer_id=$4 AND d.company_id=$5 AND d.type='INVOICE'
             AND d.request_hash=k.request_hash AND d.idempotency_key=k.key
          WHERE k.tenant_id=$1 AND k.association_id=$2 AND k.environment='SANDBOX'
            AND k.operation='CREATE_INVOICE' AND k.key=$3 FOR SHARE OF k")
        .bind(scope.tenant).bind(bound.association).bind(key).bind(bound.consumer)
        .bind(bound.company).fetch_optional(&mut *db).await)?;
    let Some(row)=row else {return Ok(None);};
    if row.try_get::<&str,_>("request_hash_version")?!=HASH_VERSION ||
        row.try_get::<&str,_>("request_hash")?!=hash {
        return Err(conflict("IDEMPOTENCY_KEY_REUSED_WITH_DIFFERENT_REQUEST"));
    }
    if row.try_get::<&str,_>("state")?!="COMMITTED" {
        return Err(conflict("IDEMPOTENCY_REQUEST_IN_PROGRESS"));
    }
    let id=row.try_get::<Option<Uuid>,_>("id")?
        .ok_or_else(||conflict("FISCAL_IDENTITY_INTEGRITY_ERROR"))?;
    if row.try_get::<Uuid,_>("issuance_point_id")? != bound.point { return Err(denied()); }
    document::fetch(db,scope,id,"INVOICE").await.map(Some)
}

pub(super) async fn record(
    db:&mut PgConnection,bound:&Resolution,id:Uuid,key:&str,hash:&str,
) -> Result<()> {
    let changed=lab_probe!("scope.bind",execute, sqlx::query("UPDATE fiscal_documents SET origin_consumer_id=$1,origin_association_id=$2
        WHERE id=$3 AND tenant_id=$4 AND company_id=$5 AND environment='SANDBOX'
          AND type='INVOICE' AND issuance_point_id=$6 AND origin_consumer_id IS NULL
          AND origin_association_id IS NULL AND idempotency_key=$7 AND request_hash=$8")
        .bind(bound.consumer).bind(bound.association).bind(id).bind(bound.tenant)
        .bind(bound.company).bind(bound.point).bind(key).bind(hash).execute(&mut *db).await)?;
    if changed.rows_affected()!=1 {return Err(denied());}
    lab_probe!("scope.idempotency",execute, sqlx::query("INSERT INTO fiscal_idempotency_keys_v2(id,tenant_id,association_id,environment,
            operation,key,request_hash_version,request_hash,state,fiscal_document_id,first_api_key_id,
            attempt_count,version,updated_at)
        VALUES(gen_random_uuid(),$1,$2,'SANDBOX','CREATE_INVOICE',$3,$4,$5,'COMMITTED',$6,$7,1,1,now())")
        .bind(bound.tenant).bind(bound.association).bind(key).bind(HASH_VERSION).bind(hash)
        .bind(id).bind(bound.actor).execute(db).await)?;
    Ok(())
}
