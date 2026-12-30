//! Synchronous LAB sales only. DB transactions never own an XSD/XAdES
//! subprocess. Each boundary takes the original locks again; no grant,
//! certificate, rendered document or current version is trusted from RAM.
use super::*;
use tokio::time::{Duration, Instant, sleep, timeout_at};

fn blocked() -> Denied { Denied::new(403, "FISCAL_ISSUANCE_BLOCKED") }
fn lost() -> Denied { conflict("PREPARATION_LEASE_LOST") }
fn changed() -> Denied { conflict("FISCAL_XML_EVIDENCE_MISMATCH") }

struct Snapshot {
    company: Identity,
    certificate: Uuid,
    fp: String,
    original: String,
    prior: Option<File>,
    status: &'static str,
    versions: Value,
}

impl Snapshot {
    async fn load(
        db: &mut PgConnection, doc: Document, allowed: Allowed, event: &mut Event,
        status: &'static str,
    ) -> Result<Self> {
        let company = identity(db, doc.tenant, doc.target).await?;
        let (certificate, fp, revision): (Uuid, String, String) = sqlx::query_as(
            "SELECT id,coalesce(fingerprint_sha256,''),xmin::text FROM fiscal_signing_certificates
             WHERE tenant_id=$1 AND company_id=$2 AND environment='SANDBOX' AND status='ACTIVE' FOR SHARE",
        )
        .bind(doc.tenant).bind(doc.target.company).fetch_optional(&mut *db)
        .await?.ok_or_else(|| Denied::new(422, "ACTIVE_CERTIFICATE_MISSING"))?;
        let row: Option<(Value, String)> = sqlx::query_as(include_str!("snapshot.sql"))
            .bind(doc.id).bind(allowed.actor).bind(delivery::secure())
            .fetch_optional(&mut *db).await?;
        // This calls the existing readiness checks after locking the inputs.
        let (_, rendered) =
            xml::render(db, allowed, doc.target, doc.kind, doc.id, event).await?;
        let (versions, order) = row.ok_or_else(changed)?;
        if delivery::secure() && !delivery::order_allowed(doc.target, doc.ty(), &order)
            && !delivery::cash_preparation(doc.target, doc.ty(), &order)
        {
            return Err(blocked());
        }
        let prior = doc.prior(db, &rendered.bytes).await?;
        Ok(Self {
            company, certificate, fp, original: rendered.bytes, prior, status,
            versions: json!([revision, versions]),
        })
    }

    fn matches(&self, next: &Self) -> Result<()> {
        fn previous(value: &Snapshot) -> Option<(&str, &str, i32)> {
            value.prior.as_ref().map(|f| (f.key.as_str(), f.digest.as_str(), f.size))
        }
        if self.versions != next.versions || self.certificate != next.certificate
            || self.fp != next.fp || self.company != next.company || self.status != next.status
            || self.original != next.original || previous(self) != previous(next)
        {
            return Err(changed());
        }
        Ok(())
    }

    async fn valid(&self, db: &mut PgConnection, until: Option<&str>) -> Result<()> {
        let valid: bool = sqlx::query_scalar(
            "SELECT valid_to IS NOT NULL AND timezone('UTC',clock_timestamp())<least(valid_to,$2::text::timestamp)
             FROM fiscal_signing_certificates WHERE id=$1 AND status='ACTIVE' AND fingerprint_sha256=$3",
        )
        .bind(self.certificate).bind(until).bind(&self.fp).fetch_one(db).await?;
        if !valid {
            return Err(Denied::new(422, "CERTIFICATE_EXPIRED"));
        }
        Ok(())
    }
}

struct Request<'a> {
    pool: &'a PgPool,
    proof: &'a auth::VerifiedRequest<'a>,
    target: Target,
    kind: Kind,
    id: Uuid,
    owner: Uuid,
    version: Option<i64>,
    verified: bool,
    committing: bool,
    event: Event,
}

#[derive(Clone, Copy)]
enum Stage<'a> {
    Reserve,
    BeforeSign(&'a Snapshot),
    Publish(&'a Snapshot, &'a Value),
}

enum Outcome {
    Busy,
    Reserved(Snapshot),
    Checked,
    Done(Signed),
}

impl Request<'_> {
    async fn release(&self, db: &mut PgConnection, require_live: bool) -> Result<()> {
        let saved = sqlx::query(
            "UPDATE fiscal_preparations SET owner_id=NULL,lease_until=NULL
             WHERE document_id=$1 AND owner_id=$2 AND version=$3
             AND (NOT $4 OR lease_until>clock_timestamp())",
        )
        .bind(self.id).bind(self.owner).bind(self.version).bind(require_live)
        .execute(db).await?;
        if require_live && saved.rows_affected() != 1 {
            return Err(lost());
        }
        Ok(())
    }

    async fn check_lease(&self, db: &mut PgConnection) -> Result<()> {
        // The document is locked first at all three boundaries. Read the clock
        // AFTER obtaining the lease lock, never before a potentially long wait.
        sqlx::query("SELECT version FROM fiscal_preparations WHERE document_id=$1 FOR UPDATE")
            .bind(self.id).execute(&mut *db).await?;
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM fiscal_preparations WHERE document_id=$1
             AND owner_id=$2 AND version=$3 AND lease_until>clock_timestamp())",
        )
        .bind(self.id).bind(self.owner).bind(self.version).fetch_one(db).await?;
        if !live { return Err(lost()); }
        Ok(())
    }

    async fn step(&mut self, stage: Stage<'_>) -> Result<Outcome> {
        let mut tx = self.pool.begin().await?;
        let key = &self.proof.key;
        let op = self.kind.operation("");
        let grant = locked_grant(&mut tx, key, Some(self.proof), self.target, self.kind, &mut self.event).await?;
        let doc = Document { tenant: grant.tenant, target: self.target, id: self.id, kind: self.kind };
        doc.lock(&mut tx).await?;
        self.verified = true;
        delivery::permit::document(&mut tx, self.id, key.id, false).await?;
        if matches!(stage, Stage::Reserve) {
            let busy: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM fiscal_preparations
                 WHERE document_id=$1 AND lease_until>clock_timestamp())",
            ).bind(self.id).fetch_one(&mut *tx).await?;
            if busy {
                tx.rollback().await?;
                return Ok(Outcome::Busy);
            }
        } else {
            self.check_lease(&mut tx).await?;
        }
        let status = doc.preparation_status(&mut tx, true).await?;
        if let Some(stored) = doc.existing(&mut tx).await? {
            if !matches!(stage, Stage::Reserve) { return Err(lost()); }
            // A completed retry uses the existing verified bytes, even after
            // a certificate replacement. No new signing or series allocation.
            delivery::permit::signature(&mut tx, self.id, &stored, false).await?;
            doc.promote_verified_credit(&mut tx, status).await?;
            let current = access::authorize(&mut tx, key, self.target, op, &mut self.event).await?;
            self.event.record(&mut tx, self.target, op, &Ok(current)).await?;
            self.committing = true;
            tx.commit().await?;
            return Ok(Outcome::Done(stored));
        }
        let mut snapshot = Snapshot::load(&mut tx, doc, grant, &mut self.event, status).await?;
        if let Stage::BeforeSign(old) | Stage::Publish(old, _) = stage {
            old.matches(&snapshot)?;
        }
        let current = access::authorize(&mut tx, key, self.target, op, &mut self.event).await?;
        doc.check_reference_age(&mut tx).await?;
        snapshot.valid(&mut tx, None).await?;
        match stage {
            Stage::Reserve => {
                // 10 s unsigned validator plus margin. Increment persisted
                // version even when recovering an abandoned reservation.
                self.version = sqlx::query_scalar(
                    "INSERT INTO fiscal_preparations AS p(document_id,version,owner_id,lease_until)
                     VALUES($1,1,$2,clock_timestamp()+interval '15 seconds')
                     ON CONFLICT(document_id) DO UPDATE SET version=p.version+1,owner_id=excluded.owner_id,
                       lease_until=excluded.lease_until
                     WHERE p.owner_id IS NULL OR p.lease_until<=clock_timestamp()
                     RETURNING version",
                ).bind(self.id).bind(self.owner).fetch_optional(&mut *tx).await?;
                if self.version.is_none() { return Ok(Outcome::Busy); }
                tx.commit().await?;
                Ok(Outcome::Reserved(snapshot))
            }
            Stage::BeforeSign(_) => {
                // XAdES and independent verification each have a 15 s timeout.
                // Validation of signed XML adds at most 10 s.
                let renewed = sqlx::query(
                    "UPDATE fiscal_preparations SET lease_until=clock_timestamp()+interval '45 seconds'
                     WHERE document_id=$1 AND owner_id=$2 AND version=$3 AND lease_until>clock_timestamp()",
                )
                .bind(self.id).bind(self.owner).bind(self.version).execute(&mut *tx).await?;
                if renewed.rows_affected() != 1 { return Err(lost()); }
                tx.commit().await?;
                Ok(Outcome::Checked)
            }
            Stage::Publish(_, output) => {
                let signed = text(output, "signed")?.as_bytes();
                let until = text(output, "to")?;
                snapshot.valid(&mut tx, Some(until)).await?;
                let mut files = Publication::default();
                let unsigned = match snapshot.prior.take() {
                    Some(prior) => prior,
                    None => files.store(snapshot.original.as_bytes())?,
                };
                let file = files.store(signed)?;
                doc.persist(&mut tx, &file, Some((snapshot.certificate, &unsigned, status))).await?;
                let data = Signed {
                    bytes: signed.to_vec(), digest: file.digest, certificate: snapshot.certificate,
                };
                delivery::permit::signature(&mut tx, self.id, &data, true).await?;
                self.event.record(&mut tx, self.target, op, &Ok(current)).await?;
                audit(&mut tx, doc.tenant, doc.target, Some(key.id), "fiscal-xml.signed", self.id, "VERIFIED").await?;
                // Time may have crossed a boundary while persisting evidence.
                access::authorize(&mut tx, key, self.target, op, &mut self.event).await?;
                doc.check_reference_age(&mut tx).await?;
                snapshot.valid(&mut tx, Some(until)).await?;
                self.release(&mut tx, true).await?;
                let xid = files.seal(&mut tx).await?;
                self.committing = true;
                if let Err(error) = tx.commit().await {
                    if let Ok(mut db) = self.pool.acquire().await {
                        files.resolve(&mut db, &xid).await;
                    }
                    return Err(error.into());
                }
                Ok(Outcome::Done(data))
            }
        }
    }

    async fn execute(&mut self) -> Result<Signed> {
        // Waiting callers own neither a DB connection nor a signing slot.
        let end = Instant::now() + Duration::from_secs(50);
        let mut wait = 100;
        let (_slot, snapshot) = loop {
            let permit = timeout_at(end, SLOTS.acquire()).await
                .map_err(|_| lost())?.map_err(|_| blocked())?;
            match self.step(Stage::Reserve).await? {
                Outcome::Done(data) => return Ok(data),
                Outcome::Reserved(snapshot) => break (permit, snapshot),
                Outcome::Busy => {
                    drop(permit);
                    if Instant::now() >= end { return Err(lost()); }
                    sleep(Duration::from_millis(wait)).await;
                    wait = (wait * 2).min(500);
                }
                Outcome::Checked => return Err(lost()),
            }
        };
        xml::validation::validate(self.kind, &snapshot.original).await?;
        if !matches!(self.step(Stage::BeforeSign(&snapshot)).await?, Outcome::Checked) {
            return Err(lost());
        }
        let output = engine::process(self.target, &snapshot.fp, &snapshot.company, Some(&snapshot.original)).await?;
        xml::validation::signed(self.kind, text(&output, "signed")?).await?;
        match self.step(Stage::Publish(&snapshot, &output)).await? {
            Outcome::Done(data) => Ok(data),
            _ => Err(lost()),
        }
    }

    async fn reject(&self, denial: Denied) -> Result<Signed> {
        // Never classify an ambiguous commit as a denial. Retry resolves the
        // linked evidence, or takes over a genuinely abandoned reservation.
        if self.committing { return Err(denial); }
        let mut tx = self.pool.begin().await?;
        if self.version.is_some() {
            self.release(&mut tx, false).await?;
        }
        let op = self.kind.operation("");
        if self.verified {
            self.event.record_document_denial(&mut tx, self.target, op, self.id, &denial).await?;
            if let Some(tenant) = self.event.tenant {
                audit(&mut tx, tenant, self.target, Some(self.proof.key.id),
                    "fiscal-xml.signing-rejected", self.id, &denial.code).await?;
            }
        } else {
            let result = Err(denial);
            self.event.record(&mut tx, self.target, op, &result).await?;
            tx.commit().await?;
            return Err(result.unwrap_err());
        }
        tx.commit().await?;
        Err(denial)
    }
}

pub(super) async fn run(
    pool: &PgPool, proof: &auth::VerifiedRequest<'_>, target: Target, kind: Kind, id: Uuid,
) -> Result<Signed> {
    if !matches!(target.environment, Environment::Sandbox)
        || !delivery::permitted(target.company)
        || kind != Kind::Invoice || !delivery::simulation()
    {
        return Err(blocked());
    }
    let mut request = Request {
        pool, proof, target, kind, id, owner: Uuid::new_v4(), version: None,
        verified: false, committing: false, event: Event::new(),
    };
    match request.execute().await {
        Ok(data) => Ok(data),
        Err(denial) => request.reject(denial).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Snapshot {
        Snapshot {
            company: ("example".into(), "01".into()),
            certificate: Uuid::from_u128(9),
            fp: "fingerprint".into(),
            original: "<lab/>".into(),
            prior: Some(File { key: "local".into(), digest: "prior".into(), size: 6 }),
            status: "READY_TO_SUBMIT",
            versions: json!(["rev", ["document", "profile", "grant", "series"]]),
        }
    }

    #[test]
    fn compare_every_input_even_when_xml_is_identical() {
        let approved = sample();
        assert!(approved.matches(&sample()).is_ok());
        for change in [
            |s: &mut Snapshot| s.company.0.push('a'),
            |s: &mut Snapshot| s.certificate = Uuid::nil(),
            |s: &mut Snapshot| s.fp.push('b'),
            |s: &mut Snapshot| s.original.push(' '),
            |s: &mut Snapshot| s.status = "XML_VALIDATED",
            |s: &mut Snapshot| s.prior = None,
            |s: &mut Snapshot| s.prior.as_mut().unwrap().digest.push('x'),
            |s: &mut Snapshot| s.prior.as_mut().unwrap().key.push('x'),
            |s: &mut Snapshot| s.prior.as_mut().unwrap().size += 1,
            |s: &mut Snapshot| s.versions[0] = json!("certificate changed"),
            |s: &mut Snapshot| s.versions[1][0] = json!("document changed"),
            |s: &mut Snapshot| s.versions[1][1] = json!("profile changed"),
        ] {
            let mut changed = sample();
            change(&mut changed);
            assert_eq!(approved.matches(&changed).unwrap_err().code, "FISCAL_XML_EVIDENCE_MISMATCH");
        }
    }
}
