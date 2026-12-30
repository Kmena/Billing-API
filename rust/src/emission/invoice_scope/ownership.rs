//! Authenticated owner of an existing synthetic FE. Never constructed from
//! caller-supplied identity, application, point or association fields.
use super::*;
use sqlx::{Postgres,Transaction};
type Tx<'a> = Transaction<'a,Postgres>;

#[derive(Clone,Copy)]
pub(in crate::emission) enum Purpose { Prepare, Read, List, Download, Submit, Status }
impl Purpose {
    fn required(self) -> &'static str {
        match self {
            Self::Prepare => "emit",
            Self::Download => "download",
            Self::Submit => "transport",
            Self::Read | Self::List | Self::Status => "read_own",
        }
    }
    fn operation(self) -> Operation<'static> {
        match self {
            Self::Read | Self::Status => Operation::ReadInvoiceIdentity,
            Self::List | Self::Download => Operation::ReadInvoiceArtifact,
            _ => Operation::Invoice,
        }
    }
}

pub(in crate::emission) struct Owner<'a> {
    pub(in crate::emission) grant: Resolution,
    pub(in crate::emission) target: Target,
    id: Uuid,
    proof: auth::InvoiceApplicant<'a>,
    point: String,
    purpose: Purpose,
}

impl<'a> Owner<'a> {
    pub(in crate::emission) fn allowed(&self) -> Allowed {
        Allowed{tenant:self.grant.tenant, actor:self.grant.actor, readiness:None}
    }

    pub(in crate::emission) async fn open(
        pool:&PgPool, headers:&'a HeaderMap, target:Target, id:Uuid,
        purpose:Purpose, event:&mut Event,
    ) -> Result<(Tx<'static>,Self)> {
    lab_span!("owner.open");
        let proof=auth::InvoiceApplicant::verify(headers,pool).await
            .map_err(|e|Denied::new(e.status().as_u16(),e.code))?;
        let mut tx=lab_probe!("begin.owner",op, pool.begin().await)?;
        match Self::bind(&mut tx,proof,Some(target),id,purpose,event).await {
            Ok(owner)=>Ok((tx,owner)),
            Err(error)=>{
                event.record(&mut tx,target,purpose.operation(),&Err(Denied::new(error.status,&error.code))).await?;
                lab_probe!("commit.owner_denial",op, tx.commit().await)?;
                Err(error)
            }
        }
    }

    pub(in crate::emission) async fn bind(
        tx:&mut Tx<'_>, proof:auth::InvoiceApplicant<'a>, target:Option<Target>, id:Uuid,
        purpose:Purpose, event:&mut Event,
    ) -> Result<Self> {
    lab_span!("owner.bind");
        event.actor=Some(proof.id());
        // Discover the point only within the caller's live association.
        // Re-check all joins after the company lock, including ownership of
        // the immutable creation ledger. No locks from different lock orders.
        let row:Option<(Uuid,String)>=lab_probe!("owner.document",fetch_optional, sqlx::query_as(
            "SELECT d.company_id,left(d.consecutive,8)
             FROM fiscal_documents d JOIN billing_lab_grants g
             ON g.actor=$1 AND g.company_id=d.company_id AND g.tenant_id=d.tenant_id
             AND g.association_id=d.origin_association_id AND g.consumer_id=d.origin_consumer_id
             AND d.environment=g.environment AND d.issuance_point_id=ANY(g.point_ids)
             WHERE d.id=$2 AND d.type='INVOICE' AND d.environment='SANDBOX' AND d.disposed_at IS NULL")
            .bind(proof.id()).bind(id).fetch_optional(&mut **tx).await)?;
        let (company,point)=row.ok_or_else(missing)?;
        let target=target.unwrap_or(Target{company,environment:Environment::Sandbox});
        if target.company!=company || delivery::permitted(company) { return Err(denied()); }
        let read_only=!matches!(purpose,Purpose::Submit | Purpose::Prepare);
        let grant=invoice_lab::resolve_for(tx,&proof,target,Some(&point),read_only).await?;
        event.tenant=Some(grant.tenant);
        let owner=Self{proof,grant,id,target,point,purpose};
        owner.check(tx).await?;
        event.record(tx,target,purpose.operation(),&Ok(owner.allowed())).await?;
        Ok(owner)
    }

    pub(in crate::emission) async fn check(&self, tx:&mut Tx<'_>) -> Result<()> {
    lab_span!("owner.recheck");
        let grant=&self.grant;
        own_projection(tx,grant).await?;
        let order:Option<String>=lab_probe!("owner.order",fetch_optional, sqlx::query_scalar(
            "SELECT d.idempotency_key FROM fiscal_documents d
             JOIN fiscal_idempotency_keys_v2 k ON k.fiscal_document_id=d.id AND k.tenant_id=d.tenant_id
               AND k.association_id=d.origin_association_id AND k.environment=d.environment
               AND k.operation='CREATE_INVOICE' AND k.key=d.idempotency_key AND k.state='COMMITTED'
               AND k.request_hash=d.request_hash AND k.request_hash_version=$7
             JOIN billing_lab_grants g ON g.tenant_id=d.tenant_id AND g.company_id=d.company_id
               AND g.actor=$8 AND g.association_id=d.origin_association_id AND g.version=$9
               AND g.consumer_id=d.origin_consumer_id AND g.environment=d.environment
               AND $10=ANY(g.operations) AND d.issuance_point_id=ANY(g.point_ids)
             WHERE d.id=$1 AND d.company_id=$2 AND d.tenant_id=$3 AND d.origin_consumer_id=$4
               AND d.origin_association_id=$5 AND d.issuance_point_id=$6 AND d.environment='SANDBOX'
               AND d.type='INVOICE' AND d.disposed_at IS NULL AND left(d.consecutive,8)=$11
             FOR UPDATE OF d FOR SHARE OF k")
            .bind(self.id).bind(grant.company).bind(grant.tenant).bind(grant.consumer)
            .bind(grant.association).bind(grant.point).bind(HASH_VERSION).bind(grant.actor)
            .bind(grant.version).bind(self.purpose.required()).bind(&self.point)
            .fetch_optional(&mut **tx).await)?;
        if !invoice_lab::candidate(self.target,true,"invoices",&order.ok_or_else(denied)?) {
            return Err(denied());
        }
        invoice_lab::revalidate(tx,&self.proof,self.target,Some(&self.point),grant).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::invoice_lab::tests::{headers,lab_pool};
    use Purpose::*;

    #[test]
    fn operation_rights_are_distinct() {
        for (intent,permission,scope) in [
            (Read,"read_own","invoices:read"), (Status,"read_own","invoices:read"),
            (List,"read_own","invoices:read"), (Download,"download","invoices:read"),
            (Prepare,"emit","invoices:write"), (Submit,"transport","invoices:write"),
        ] {
            assert_eq!(intent.required(),permission);
            assert_eq!(intent.operation().policy().1,scope);
        }
    }

    async fn checks() -> std::result::Result<(),&'static str> {
        let pool=lab_pool().await?;
        if !invoice_lab::catalog_ready(&pool).await { return Err("clone"); }
        let headers=headers(1,"a")?;
        let proof=auth::InvoiceApplicant::verify(&headers,&pool).await.map_err(|_|"actor")?;
        let id:Uuid=sqlx::query_scalar("SELECT d.id FROM billing_lab_grants g
            JOIN fiscal_documents d ON d.origin_association_id=g.association_id
            AND d.tenant_id=g.tenant_id AND d.company_id=g.company_id AND d.origin_consumer_id=g.consumer_id
            AND d.environment=g.environment AND d.type='INVOICE' AND d.disposed_at IS NULL
            WHERE g.actor=$1 ORDER BY d.id LIMIT 1")
            .bind(proof.id()).fetch_one(&pool).await.map_err(|_|"fixture")?;
        for (remove,expected) in [
            ("emit",     [true,true,true,true,false,false]),
            ("read_own", [false,false,false,false,false,false]),
            ("download", [true,true,true,false,true,true]),
            ("transport",[true,true,true,true,true,false]),
        ] {
            let mut tx=pool.begin().await.map_err(|_|"begin")?;
            let proof=auth::InvoiceApplicant::verify(&headers,&pool).await.map_err(|_|"actor")?;
            let owner=Owner::bind(&mut tx,proof,None,id,Submit,&mut Event::new()).await
                .map_err(|_|"baseline")?;
            let n=sqlx::query("UPDATE fiscal_association_grants SET operations=array_remove(operations,$1)
                WHERE association_id=$2 AND company_id=$3 AND tenant_id=$4 AND environment='SANDBOX'
                 AND $1=ANY(operations)").bind(remove).bind(owner.grant.association)
                 .bind(owner.grant.company).bind(owner.grant.tenant)
                 .execute(&mut *tx).await.map_err(|_|"transient grant")?.rows_affected();
            if n!=1 || !matches!(owner.check(&mut tx).await,Err(e) if e.status==403) {
                return Err("stale scope");
            }
            for (purpose,allow) in [Read,Status,List,Download,Prepare,Submit].into_iter().zip(expected) {
                let proof=auth::InvoiceApplicant::verify(&headers,&pool).await.map_err(|_|"actor")?;
                let opened=Owner::bind(&mut tx,proof,Some(owner.target),id,purpose,&mut Event::new()).await;
                match opened {
                    Ok(current) if allow=>current.check(&mut tx).await.map_err(|_|"version")?,
                    Err(e) if !allow && e.status==403=>(),
                    _=>return Err("purpose mismatch"),
                }
            }
            tx.rollback().await.map_err(|_|"rollback")?;
        }
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    #[ignore="requires the isolated synthetic F2a orders"]
    async fn scope_purpose() {
        if let Err(reason)=checks().await {panic!("scope test: {reason}");}
        println!("LAB_F2B_OK checks=24 stale=4 rollback=4 committed_writes=0");
    }
}
