use super::*;
use axum::http::{HeaderMap, HeaderValue};
use sqlx::postgres::{PgConnectOptions,PgPoolOptions};
use std::collections::BTreeSet;

#[test]
fn feature_alone_is_not_activation() {
    assert!(!enabled());
}

pub(crate) fn headers(index:usize, role:&str) -> Result<HeaderMap, &'static str> {
    // Only pre-existing synthetic aliases from the isolated fixture.
    let file = format!("/keys/actors/{role}-{index}");
    let data = std::fs::read(file).map_err(|_| "synthetic fixture")?;
    let mut value = HeaderValue::from_bytes(data.trim_ascii()).map_err(|_| "fixture format")?;
    value.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", value);
    Ok(headers)
}

pub(crate) async fn lab_pool() -> Result<PgPool, &'static str> {
    if !enabled() { return Err("disabled"); }
    let options = env::var("DATABASE_URL").map_err(|_| "no catalog")?
        .parse::<PgConnectOptions>().map_err(|_| "invalid catalog")?;
    if options.get_host()!="db" || options.get_port()!=5432 || options.get_username()!="vt06"
        || options.get_database()!=Some("vt06") || options.get_socket().is_some()
    { return Err("not scope database"); }
    let pool = PgPoolOptions::new().max_connections(2).connect_with(options).await
        .map_err(|_|"catalog inaccessible")?;
    Ok(pool)
}

async fn check_scope() -> Result<(), &'static str> {
    let pool=lab_pool().await?;
    let mut actors=BTreeSet::new();
    let mut tenants=BTreeSet::new();
    let mut companies=BTreeSet::new();
    let mut associations=BTreeSet::new();
    let mut apps=BTreeSet::new();
    for i in 1..=4 {
        for role in ["a","b","a2"] {
            let headers=headers(i,role)?;
            let proof=InvoiceApplicant::verify(&headers,&pool).await.map_err(|_| "proof")?;
            let bound:Uuid=sqlx::query_scalar("SELECT company_id FROM billing_lab_grants WHERE actor=$1")
                .bind(proof.id()).fetch_one(&pool).await.map_err(|_|"binding")?;
            let target=Target{company:bound,environment:Environment::Sandbox};
            let mut tx=pool.begin().await.map_err(|_| "begin")?;
            let scope=resolve(&mut tx,&proof,target,None).await.map_err(|e| {
                if e.status==503 {"snapshot SQL"} else {"snapshot denied"}
            })?;
            if scope.version!=1 || scope.point.is_nil() {return Err("invalid policy");}
            actors.insert(scope.actor);
            companies.insert(scope.company);
            tenants.insert(scope.tenant);
            apps.insert(scope.consumer);
            associations.insert(scope.association);
            revalidate(&mut tx,&proof,target,Some("00100006"),&scope).await.map_err(|_|"point")?;
            let other = sqlx::query_scalar("SELECT company_id FROM billing_lab_grants
                WHERE tenant_id=$1 AND company_id<>$2 LIMIT 1")
                .bind(scope.tenant).bind(bound).fetch_one(&mut *tx).await.map_err(|_|"foreign scope")?;
            for (destination,code) in [
                (Target{company:other,..target},None),
                (Target{environment:Environment::Production,..target},None),
                (target,Some("99999999")),
            ] {
                if !matches!(resolve(&mut tx,&proof,destination,code).await,Err(e) if e.status==403) {
                    return Err("unexpected scope decision");
                }
            }
            if actors.len()==1 {
                // The only writes in the fixture are grant negatives, never
                // credentials or assignments. The outer transaction rolls back.
                for change in [
                    "SET active=false",
                    "SET active=true,operations=array_remove(operations,'emit')",
                    "SET operations=array_append(operations,'emit')",
                ] {
                    let sql=format!("UPDATE fiscal_association_grants {change}
                         WHERE association_id=$1 AND tenant_id=$2 AND company_id=$3 AND environment='SANDBOX'");
                    let n=sqlx::query(&sql).bind(scope.association).bind(scope.tenant).bind(scope.company)
                        .execute(&mut *tx).await.map_err(|_|"transient grant")?.rows_affected();
                    if n!=1 || !matches!(revalidate(&mut tx,&proof,target,None,&scope).await,Err(e) if e.status==403) {
                        return Err("stale grant");
                    }
                    let current=resolve(&mut tx,&proof,target,None).await;
                    if change.starts_with("SET operations=") {
                        if !matches!(current,Ok(g) if g.version>1) {return Err("version");}
                    } else if !matches!(current, Err(e) if e.status==403) {
                        return Err("grant negative");
                    }
                }
            }
            tx.rollback().await.map_err(|_|"rollback")?;
            if actors.len()==1 {
                let order=format!("sim-cobros-{}",Uuid::new_v4());
                if !candidate(target,true,"invoices",&order)
                    || candidate(target,false,"invoices",&order)
                    || candidate(target,true,"invoices","sim-cobros-invalid")
                    || ["tickets","receiver-messages","credit-notes","debit-notes"]
                       .iter().any(|resource|candidate(target,true,resource,&order))
                {return Err("route");}
                if !matches!(crate::auth::authenticate(&headers,&pool).await,
                    Err(e) if e.code=="INTEGRATION_PROFILE_NOT_AUTHORIZED") {return Err("v1 boundary");}
                if !matches!(preview(&pool,&headers,target,None).await,Err(e) if e.status==403) {
                    return Err("write boundary");
                }
            }
        }
    }
    if [actors.len(),tenants.len(),companies.len(),associations.len(),apps.len()]!=[12,2,4,8,4] {
        return Err("topology");
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore="requires the isolated synthetic ba01-scope fixture"]
async fn scope_catalog() {
    if let Err(reason)=check_scope().await {panic!("scope test: {reason}");}
    println!("LAB_F1_OK actors=12 tenants=2 companies=4 associations=8 apps=4 committed_writes=0");
}
