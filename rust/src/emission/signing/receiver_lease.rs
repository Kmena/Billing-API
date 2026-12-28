//! The MR signature belongs to one PREPARE_MR attempt. No other party
//! may release that lease or publish the bytes on behalf of a successor.
use super::*;
use sqlx::{Postgres, Transaction};

pub(in crate::emission) struct ReceiverLease<'a> {
    pub job: Uuid,
    pub message: Uuid,
    pub owner: Uuid,
    pub version: i64,
    pub actor: Uuid,
    pub tenant: Uuid,
    pub company: Uuid,
    pub sequence: &'a str,
    pub clave: &'a str,
    pub attempt: i32,
    pub tls: bool,
}

fn lost() -> Denied {
    conflict("PREPARATION_LEASE_LOST")
}

impl ReceiverLease<'_> {
    fn validate(&self, observed: Option<(Uuid, i64, bool)>) -> Result<()> {
        match observed {
            Some((owner, version, true)) if owner == self.owner && version == self.version => Ok(()),
            _ => Err(lost()),
        }
    }

    pub(super) async fn lock(&self, db: &mut PgConnection, doc: Document, actor: Uuid) -> Result<()> {
        if !doc.mr() || !matches!(doc.target.environment, Environment::Sandbox) ||
            doc.tenant != self.tenant || doc.target.company != self.company ||
            doc.id != self.message || actor != self.actor {
            return Err(lost());
        }

        // Do not block takeover while waiting on the certificate. Existing
        // verified evidence can be reused even if its certificate was rotated.
        sqlx::query("SELECT c.id FROM fiscal_signing_certificates c
            WHERE c.tenant_id=$1 AND c.company_id=$2 AND c.environment='SANDBOX' AND c.status='ACTIVE'
              AND NOT EXISTS (SELECT FROM receiver_artifacts WHERE message_id=$3 AND kind='SIGNED_XML')
            FOR SHARE OF c")
            .bind(self.tenant).bind(self.company).bind(self.message).execute(&mut *db).await?;
        // Same lock order as expiry. Always sample the clock in a new statement
        // once the locks have actually been obtained, not before a lock wait.
        sqlx::query("SELECT id FROM fiscal_jobs WHERE id=$1 FOR UPDATE")
            .bind(self.job).execute(&mut *db).await?;
        sqlx::query("SELECT m.id FROM receiver_messages m JOIN fiscal_attempts a
            ON a.job_id=$2 AND a.lease_version=$3 WHERE m.id=$1 FOR UPDATE OF m,a")
            .bind(self.message).bind(self.job).bind(self.version).execute(&mut *db).await?;
        if receiver_journal::pending(self.job)? { return Err(lost()); }
        self.check(db).await
    }

    pub(super) async fn check(&self, db: &mut PgConnection) -> Result<()> {
        delivery::permit::job(db,self.job,self.message,self.actor,true).await.map_err(|_|lost())?;
        let row = sqlx::query_as("SELECT j.owner_id,j.lease_version,
                j.lease_until>clock_timestamp() AND
                coalesce(j.review_until,j.created_at+make_interval(secs=>(j.policy->>'AGE')::int))>clock_timestamp()
            FROM fiscal_jobs j JOIN receiver_messages m ON m.id=j.receiver_message_id
            JOIN fiscal_attempts a ON a.job_id=j.id AND a.lease_version=j.lease_version
            WHERE j.id=$1 AND j.receiver_message_id=$2 AND j.actor_id=$3 AND j.phase='PREPARE_MR'
              AND j.owner_id IS NOT NULL AND j.result IS NULL AND j.resolved_at IS NULL
              AND j.post_count=0 AND j.query_count=0 AND NOT j.acknowledged AND NOT j.uncertain
              AND a.owner_id=j.owner_id AND a.phase=j.phase AND a.phase_attempt=$4
              AND a.finished_at IS NULL AND a.result IS NULL
              AND m.tenant_id=$5 AND m.company_id=$6 AND m.environment='SANDBOX'
              AND m.invoice_key=$7 AND m.receiver_sequence=$8 AND m.delivery_status IN ('QUEUED','RETRY_PENDING')
              AND coalesce(j.policy->>'transport','SIMULATOR_HTTP')=$9")
            .bind(self.job).bind(self.message).bind(self.actor).bind(self.attempt)
            .bind(self.tenant).bind(self.company).bind(self.clave).bind(self.sequence)
            .bind(delivery::route().ok_or_else(lost)?)
            .fetch_optional(db).await?;
        self.validate(row)
    }

    pub(super) async fn advance(
        &self, mut tx: Transaction<'_, Postgres>, files: &mut Publication, digest: &str,
    ) -> Result<()> {
        if self.tls {
            let bound = sqlx::query("UPDATE fiscal_tls_orders o SET signed_sha256=a.sha256
                FROM receiver_artifacts a
                WHERE o.job_id=$1 AND o.receiver_message_id=$2 AND o.tenant_id=$3 AND o.company_id=$4
                  AND o.clave=$5 AND o.receiver_sequence=$6 AND o.route=$8
                  AND o.signed_sha256 IS NULL AND o.post_reserved_at IS NULL
                  AND a.message_id=o.receiver_message_id AND a.kind='SIGNED_XML' AND a.sha256=$7
                  AND o.tenant_id=a.tenant_id AND o.company_id=a.company_id AND a.environment='SANDBOX'")
                .bind(self.job).bind(self.message).bind(self.tenant).bind(self.company)
                .bind(self.clave).bind(self.sequence).bind(digest).bind(delivery::route().ok_or_else(lost)?).execute(&mut *tx).await?;
            if bound.rows_affected() != 1 {
                return Err(lost());
            }
        }
        self.check(&mut tx).await?;
        let (publication_xid, unsigned_key, unsigned_hash, signed_key, signed_hash):
            (String,String,String,String,String) = sqlx::query_as(
                "SELECT pg_current_xact_id()::text,unsigned_xml_storage_key,unsigned_xml_sha256,storage_key,sha256
                 FROM receiver_artifacts WHERE message_id=$1 AND tenant_id=$2 AND company_id=$3
                 AND environment='SANDBOX' AND kind='SIGNED_XML' FOR SHARE")
            .bind(self.message).bind(self.tenant).bind(self.company).fetch_one(&mut *tx).await?;
        if signed_hash != digest { return Err(lost()); }
        self.check(&mut tx).await?;
        let objects = files.receiver_objects()?;
        if !objects.is_empty() && (objects.len()!=2 || objects[0].0 != unsigned_key || objects[1].0 != signed_key) {
            return Err(lost());
        }
        receiver_journal::publish(self, objects, &publication_xid, digest)?;
        File::verified(&unsigned_key, &unsigned_hash, None)?;
        File::verified(&signed_key, &signed_hash, None)?;
        // This is the final statement before COMMIT. Locked rows cannot change
        // hands between the fence and the atomic SIGNED -> TOKEN transition.
        let xid: Option<String> = sqlx::query_scalar(
            "WITH moved AS (
                UPDATE fiscal_jobs j SET phase='TOKEN', last_code='SIGNED',
                    owner_id=NULL, lease_until=NULL, run_at=greatest(run_at,clock_timestamp())
                WHERE j.id=$1 AND j.receiver_message_id=$2 AND j.owner_id=$3 AND j.lease_version=$4
                  AND j.phase='PREPARE_MR' AND j.result IS NULL AND j.resolved_at IS NULL
                  AND j.lease_until>clock_timestamp() AND
                  coalesce(j.review_until,j.created_at+make_interval(secs=>(j.policy->>'AGE')::int))>clock_timestamp()
                RETURNING j.run_at
            ), recorded AS (
                UPDATE fiscal_attempts a SET result='SIGNED',finished_at=clock_timestamp(),
                    next_phase='TOKEN',next_at=moved.run_at FROM moved
                WHERE a.job_id=$1 AND a.owner_id=$3 AND a.lease_version=$4 AND a.phase='PREPARE_MR'
                  AND a.finished_at IS NULL AND a.result IS NULL
                RETURNING a.job_id
            ), projected AS (
                UPDATE receiver_messages m SET delivery_status='IN_PROGRESS' FROM recorded
                WHERE m.id=$2 AND m.tenant_id=$5 AND m.company_id=$6 AND m.environment='SANDBOX'
                  AND m.delivery_status IN ('QUEUED','RETRY_PENDING')
                RETURNING m.id
            ) SELECT pg_current_xact_id()::text FROM projected, fiscal_jobs before_move
                WHERE before_move.id=$1 AND before_move.owner_id=$3 AND before_move.lease_version=$4
                  AND before_move.lease_until>clock_timestamp()")
            .bind(self.job).bind(self.message).bind(self.owner).bind(self.version)
            .bind(self.tenant).bind(self.company).fetch_optional(&mut *tx).await?;
        if xid.as_deref() != Some(publication_xid.as_str()) { return Err(lost()); }
        if tx.commit().await.is_err() {
            // Durable journal recovery is mandatory before the next admission,
            // including after a process exit or prolonged database outage.
            return Err(Denied::new(503, "PREPARATION_COMMIT_UNCERTAIN"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t09_lost_lease_before_persist_or_publish() {
        let lease = ReceiverLease {
            job: Uuid::new_v4(), message: Uuid::new_v4(), owner: Uuid::new_v4(), version: 3,
            actor: Uuid::new_v4(), tenant: Uuid::new_v4(), company: Uuid::new_v4(), sequence: "",
            clave: "", attempt: 1, tls: true,
        };
        assert!(lease.validate(Some((lease.owner, 3, true))).is_ok());
        for stale in [None,Some((lease.owner, 3, false)),Some((lease.owner, 4, true)),
            Some((Uuid::new_v4(), 3, true))] {
            assert_eq!(lease.validate(stale).err().unwrap().code, "PREPARATION_LEASE_LOST");
            let mut files = Publication::staged();
            // No storage or path is required before the final fence.
            assert!(files.store(b"synthetic unsigned").is_ok());
            assert!(files.store(b"synthetic signed").is_ok());
            assert!(lease.validate(stale).and_then(|_| files.receiver_objects()).is_err());
            assert_eq!(files.receiver_objects().unwrap().len(), 2);
        }
    }
}
