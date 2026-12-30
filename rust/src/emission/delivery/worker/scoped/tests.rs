//! SQLx only against the pre-dispatch isolated fixture. No network calls.
use super::*;

async fn checks()->std::result::Result<(),&'static str> {
    let pool=invoice_lab::tests::lab_pool().await?;
    let mut cursor=recover(&pool).await.map_err(|_|"clone")?;
    if !cursor.is_nil() {return Err("fixture");}
    let health=env::var("BILLING_STAG_ALLOWED_COMPANY_ID").ok()
        .and_then(|s|Uuid::parse_str(&s).ok()).ok_or("route")?;
    let mut companies=std::collections::BTreeSet::new();
    for _ in 0..4 {
        let (company,ms)=turn(&pool,health,cursor).await.map_err(|_|"route")?.ok_or("fixture")?;
        if ms>0 || !companies.insert(company) {return Err("topology");}
        cursor=company;
        let mut tx=pool.begin().await.map_err(|_|"begin")?;
        if !slot(&mut tx).await.map_err(|_|"slot")? {return Err("slot");}
        let row=sqlx::query(CLAIM_V2).bind(company).bind("SIMULATOR_TLS").bind(approved_order())
            .fetch_one(&mut *tx).await.map_err(|_|"claim")?;
        let mut job=Job::from(row,Uuid::new_v4()).map_err(|_|"job")?;
        let baseline=approve(&mut tx,&job).await.map_err(|_|"baseline")?;
        let _=baseline.verify(&mut tx,&job).await.map_err(|_|"material")?;
        let actor=job.actor;
        job.actor=sqlx::query_scalar("SELECT actor FROM billing_lab_grants
            WHERE company_id=$1 AND association_id<>$2 LIMIT 1")
            .bind(company).bind(baseline.grant.association).fetch_one(&mut *tx).await.map_err(|_|"fixture")?;
        if !matches!(approve(&mut tx,&job).await,Err(e) if e.status==403) {return Err("crossed");}
        job.actor=actor;
        for (reason,change) in [
            ("disabled","active=false"),
            ("expired","valid_from='-infinity',valid_until=clock_timestamp()-interval '1 second'"),
            ("stale","active=active"),
        ] {
            sqlx::query("SAVEPOINT baseline").execute(&mut *tx).await.map_err(|_|"begin")?;
            let n=sqlx::query(&format!("UPDATE fiscal_association_grants SET {change}
              WHERE association_id=$1 AND tenant_id=$2 AND company_id=$3 AND environment='SANDBOX'"))
              .bind(baseline.grant.association).bind(job.doc.tenant).bind(company)
              .execute(&mut *tx).await.map_err(|_|"transient grant")?.rows_affected();
            if n!=1 {return Err("transient grant");}
            if !matches!(baseline.verify(&mut tx,&job).await,Err(e) if e.status==403) {
                return Err(reason);
            }
            if reason=="stale" && !matches!(approve(&mut tx,&job).await,Ok(a) if a.grant.version>baseline.grant.version) {
                return Err("stale scope");
            }
            sqlx::query("ROLLBACK TO SAVEPOINT baseline").execute(&mut *tx).await.map_err(|_|"rollback")?;
        }
        let _=baseline.verify(&mut tx,&job).await.map_err(|_|"restore")?;
        tx.rollback().await.map_err(|_|"rollback")?;
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore="requires the untouched isolated synthetic F2b queue"]
async fn scope_worker() {
    if let Err(reason)=checks().await { panic!("scope test: {reason}"); }
    println!("LAB_F3_OK companies=4 crossed=4 expired=4 disabled=4 stale=4 restored=4 committed_writes=0");
}
