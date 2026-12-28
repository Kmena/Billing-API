//! Recovery for MR XML publication. Writers and recovery hold the same
//! fiscal_jobs row FOR UPDATE. A process exit cannot drop that durable proof.
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

fn hold() -> Denied { Denied::new(503, "PREPARATION_RECOVERY_PENDING") }

trait Disk<T> {
    fn disk(self) -> Result<T>;
}
impl<T> Disk<T> for io::Result<T> {
    fn disk(self) -> Result<T> { self.map_err(|_| hold()) }
}

fn hash(data: &[u8]) -> String { format!("{:x}", Sha256::digest(data)) }
fn sync(dir: &Path) -> Result<()> { fs::File::open(dir).disk()?.sync_all().disk() }

fn directory(root: &Path) -> Result<PathBuf> {
    let dir = root.join(".mr-pending");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => sync(root)?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(hold()),
    }
    let meta = fs::symlink_metadata(&dir).disk()?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 { return Err(hold()); }
    Ok(dir)
}

fn create(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(path).disk()?;
    file.write_all(data).disk()?;
    file.sync_all().disk()
}

fn record(dir: &Path, job: Uuid) -> PathBuf { dir.join(format!("{job}.json")) }
fn parse(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id).ok().filter(|v| !v.is_nil() && v.to_string() == id).ok_or_else(hold)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Object {
    key: String,
    sha256: String,
    size: usize,
}

impl Object {
    fn stage(&self, dir: &Path) -> PathBuf { dir.join(format!("{}.stage", self.key)) }

    fn check(&self, path: &Path) -> Result<Option<(u64, u64)>> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(hold()),
        };
        if !meta.is_file() || meta.len() != self.size as u64 || meta.mode() & 0o077 != 0 ||
            meta.nlink() > 2 || hash(&fs::read(path).disk()?) != self.sha256 {
            return Err(hold());
        }
        Ok(Some((meta.dev(), meta.ino())))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    job: String,
    message: String,
    tenant: String,
    company: String,
    version: i64,
    attempt: i32,
    xid: String,
    tls: bool,
    objects: [Object; 2], // unsigned, signed
}

#[derive(Clone, Copy, PartialEq)]
enum Resolution { Aborted, Committed }

impl Journal {
    fn new(lease: &ReceiverLease<'_>, xid: &str, staged: &[(String, Vec<u8>)]) -> Result<Self> {
        let objects = staged.iter().map(|(key, data)| Object {
            key: key.clone(), sha256: hash(data), size: data.len(),
        }).collect::<Vec<_>>().try_into().map_err(|_| hold())?;
        let j = Self {
            job: lease.job.to_string(), message: lease.message.to_string(),
            tenant: lease.tenant.to_string(), company: lease.company.to_string(),
            version: lease.version, attempt: lease.attempt, tls: lease.tls,
            xid: xid.into(), objects,
        };
        j.validate(lease.job)?;
        Ok(j)
    }

    fn validate(&self, job: Uuid) -> Result<()> {
        if parse(&self.job)? != job || self.attempt <= 0 || self.version <= 0 ||
            self.xid.parse::<u64>().unwrap_or(0) == 0 || self.objects[0].key == self.objects[1].key {
            return Err(hold());
        }
        parse(&self.message)?;
        parse(&self.tenant)?;
        parse(&self.company)?;
        for object in &self.objects {
            parse(object.key.strip_suffix(".xml").ok_or_else(hold)?)?;
            if !(1..=16*1024*1024).contains(&object.size) || object.sha256.len()!=64 ||
                !object.sha256.bytes().all(|c| c.is_ascii_hexdigit()) { return Err(hold()); }
        }
        Ok(())
    }

    fn read(dir: &Path, job: Uuid) -> Result<Option<Self>> {
        let path = record(dir, job);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(hold()),
        };
        if !meta.is_file() || meta.nlink()!=1 || meta.len()>4096 || meta.mode() & 0o077 != 0 {
            return Err(hold());
        }
        let bytes = fs::read(path).disk()?;
        let j: Self = serde_json::from_slice(&bytes).map_err(|_| hold())?;
        j.validate(job)?;
        Ok(Some(j))
    }

    fn publish(&self, root: &Path, staged: &[(String, Vec<u8>)]) -> Result<()> {
        let dir = directory(root)?;
        // create_new and immutable random names preclude replacing another attempt.
        for obj in &self.objects {
            if obj.check(&root.join(&obj.key))?.is_some() || obj.check(&obj.stage(&dir))?.is_some() {
                return Err(hold());
            }
        }
        create(&record(&dir, parse(&self.job)?), &serde_json::to_vec(self).map_err(|_| hold())?)?;
        sync(&dir)?;
        for (obj, (_, data)) in self.objects.iter().zip(staged) {
            create(&obj.stage(&dir), data)?;
        }
        sync(&dir)?;
        for obj in &self.objects {
            fs::hard_link(obj.stage(&dir), root.join(&obj.key)).disk()?;
        }
        sync(root)?;
        self.verify(root, &dir, Resolution::Committed, true)
    }

    fn verify(&self, root: &Path, dir: &Path, outcome: Resolution, publishing: bool) -> Result<()> {
        for obj in &self.objects {
            let final_id = obj.check(&root.join(&obj.key))?;
            let witness = obj.check(&obj.stage(dir))?;
            if (outcome == Resolution::Committed && final_id.is_none()) ||
                (publishing && witness.is_none()) ||
                (final_id.is_some() && witness.is_some() && final_id != witness) ||
                (outcome == Resolution::Aborted && final_id.is_some() && witness.is_none()) {
                return Err(hold());
            }
        }
        Ok(())
    }

    fn reconcile(&self, root: &Path, proof: Option<Resolution>) -> Result<()> {
        let outcome = proof.ok_or_else(hold)?;
        let dir = directory(root)?;
        // Preflight BOTH objects before touching either. Keep the private hard
        // links until removal of any aborted public names is itself durable.
        self.verify(root, &dir, outcome, false)?;
        if outcome == Resolution::Aborted {
            for obj in &self.objects {
                let public = root.join(&obj.key);
                if let Some(identity) = obj.check(&public)? {
                    if obj.check(&obj.stage(&dir))? != Some(identity) { return Err(hold()); }
                    fs::remove_file(public).disk()?;
                }
            }
            sync(root)?;
        }
        for obj in &self.objects {
            let private = obj.stage(&dir);
            if obj.check(&private)?.is_some() { fs::remove_file(private).disk()?; }
        }
        sync(&dir)?;
        fs::remove_file(record(&dir, parse(&self.job)?)).disk()?;
        sync(&dir)
    }

    // The caller holds the row lock in a fresh transaction, so the transaction
    // that published this journal has either committed or rolled back.
    async fn evidence(&self, db: &mut PgConnection) -> Result<Option<Resolution>> {
        let job = parse(&self.job)?;
        let message = parse(&self.message)?;
        let tenant = parse(&self.tenant)?;
        let company = parse(&self.company)?;
        let [unsigned,signed] = &self.objects;
        let state: Option<String> = sqlx::query_scalar("SELECT pg_xact_status($1::text::xid8)")
            .bind(&self.xid).fetch_one(&mut *db).await?;
        if state.as_deref() == Some("aborted") {
            // Fail closed instead of racing a concurrent reference insertion.
            sqlx::query("LOCK TABLE receiver_artifacts, fiscal_artifacts, fiscal_xml_artifacts,
                fiscal_submissions IN SHARE MODE NOWAIT").execute(&mut *db).await?;
        }
        let evidence: Option<(bool, bool, bool)> = sqlx::query_as(
            "SELECT coalesce(a.result='SIGNED' AND a.finished_at IS NOT NULL AND a.next_phase='TOKEN', false)
               AND EXISTS (SELECT FROM receiver_artifacts x WHERE x.message_id=m.id
                  AND x.company_id=m.company_id AND x.tenant_id=m.tenant_id AND x.environment=m.environment
                  AND x.kind='SIGNED_XML' AND x.storage_key=$7 AND x.sha256=$8
                  AND x.unsigned_xml_storage_key=$9 AND x.unsigned_xml_sha256=$10)
               AND (NOT $11 OR EXISTS (SELECT FROM fiscal_tls_orders o WHERE o.job_id=j.id
                  AND o.receiver_message_id=m.id AND o.company_id=m.company_id AND o.tenant_id=m.tenant_id
                  AND o.route=$12 AND o.clave=m.invoice_key AND o.receiver_sequence=m.receiver_sequence
                  AND o.signed_sha256=$8)),
             a.result IS NULL AND a.finished_at IS NULL AND j.phase='PREPARE_MR' AND j.result IS NULL
               AND NOT EXISTS (SELECT FROM receiver_artifacts WHERE message_id=m.id AND kind='SIGNED_XML')
               AND NOT EXISTS (SELECT FROM fiscal_tls_orders WHERE job_id=j.id AND signed_sha256 IS NOT NULL),
             EXISTS (SELECT FROM receiver_artifacts WHERE storage_key IN ($7,$9) OR unsigned_xml_storage_key IN ($7,$9))
               OR EXISTS (SELECT FROM fiscal_artifacts WHERE storage_key IN ($7,$9))
               OR EXISTS (SELECT FROM fiscal_xml_artifacts WHERE signed_xml_storage_key IN ($7,$9)
                       OR unsigned_xml_storage_key IN ($7,$9))
               OR EXISTS (SELECT FROM fiscal_submissions WHERE signed_xml_storage_key IN ($7,$9) OR response_storage_key IN ($7,$9))
             FROM fiscal_jobs j JOIN receiver_messages m ON m.id=j.receiver_message_id
             JOIN fiscal_attempts a ON a.job_id=j.id AND a.lease_version=$5
             WHERE j.id=$1 AND m.id=$2 AND m.tenant_id=$3 AND m.company_id=$4 AND m.environment='SANDBOX'
               AND a.phase='PREPARE_MR' AND a.phase_attempt=$6 AND j.lease_version>=a.lease_version
               AND coalesce(j.policy->>'transport','SIMULATOR_HTTP')=$12
             FOR UPDATE OF m,a")
            .bind(job).bind(message).bind(tenant).bind(company).bind(self.version).bind(self.attempt)
            .bind(&signed.key).bind(&signed.sha256).bind(&unsigned.key).bind(&unsigned.sha256).bind(self.tls)
            .bind(delivery::route().ok_or_else(hold)?)
            .fetch_optional(db).await?;
        Ok(resolve(state.as_deref(), evidence))
    }
}

fn resolve(state: Option<&str>, evidence: Option<(bool,bool,bool)>) -> Option<Resolution> {
    match (state, evidence) {
        (Some("committed"), Some((true,false,true))) => Some(Resolution::Committed),
        (Some("aborted"), Some((false,true,false))) => Some(Resolution::Aborted),
        _ => None,
    }
}

pub(super) fn publish(lease: &ReceiverLease<'_>, staged: Vec<(String,Vec<u8>)>, xid: &str, digest: &str) -> Result<()> {
    if staged.is_empty() { return Ok(()); } // Existing, already committed signature.
    let journal = Journal::new(lease, xid, &staged)?;
    if journal.objects[1].sha256 != digest { return Err(hold()); }
    journal.publish(&storage::root()?, &staged)
}

// Called with fiscal_jobs FOR UPDATE after claim selection and before any
// signing. Closes the race between scanning the directory and taking a job.
pub(in crate::emission) fn pending(job: Uuid) -> Result<bool> {
    let dir = directory(&storage::root()?)?;
    Ok(Journal::read(&dir, job)?.is_some())
}

pub(in crate::emission) async fn recover(pool: &PgPool, company: Uuid) -> Result<()> {
    let root = storage::root()?;
    let dir = directory(&root)?;
    for entry in fs::read_dir(&dir).disk()? {
        let name = entry.disk()?.file_name().into_string().map_err(|_| hold())?;
        let Some(raw) = name.strip_suffix(".json") else { continue };
        let job = parse(raw)?;
        let mut tx = pool.begin().await?;
        // No row lock can be granted until a lost COMMIT is resolved. Another
        // worker may already have drained this entry. Re-read after locking.
        let locked = sqlx::query("SELECT id FROM fiscal_jobs WHERE id=$1 FOR UPDATE NOWAIT")
            .bind(job).fetch_optional(&mut *tx).await?;
        if let Some(journal) = Journal::read(&dir, job)? {
            if locked.is_none() || parse(&journal.company)? != company { return Err(hold()); }
            let proof = journal.evidence(&mut tx).await?;
            journal.reconcile(&root, proof)?;
        }
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Per-test tmpfs, no environment mutation, no database, no credentials.
    fn published() -> (PathBuf, Uuid) {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let lease = ReceiverLease {
            job: Uuid::new_v4(), message: Uuid::new_v4(), owner: Uuid::new_v4(), version: 4,
            actor: Uuid::new_v4(), tenant: Uuid::new_v4(), company: Uuid::new_v4(), sequence: "",
            clave: "", attempt: 1, tls: true,
        };
        let staged = vec![(format!("{}.xml", Uuid::new_v4()), b"synthetic unsigned".to_vec()),
                          (format!("{}.xml", Uuid::new_v4()), b"synthetic signed".to_vec())];
        Journal::new(&lease, "1234", &staged).unwrap().publish(&root,&staged).unwrap();
        // Only the disk record survives a process restart.
        (root, lease.job)
    }

    fn reload(root: &Path, job: Uuid) -> Journal {
        Journal::read(&directory(root).unwrap(), job).unwrap().unwrap()
    }

    #[test]
    fn t09_journal_commit_response_lost_then_database_unavailable() {
        for committed in [false, true] {
            let (root, job) = published();
            let dir = directory(&root).unwrap();
            let mut original = Vec::new();
            for obj in &reload(&root,job).objects {
                original.push(obj.check(&root.join(&obj.key)).unwrap().unwrap());
            }
            for state in [None, Some("in progress")] {
                let journal = reload(&root,job);
                assert!(journal.reconcile(&root,resolve(state,None)).is_err());
                assert!(journal.verify(&root,&dir,Resolution::Committed,true).is_ok());
            }
            let journal = reload(&root,job);
            let proof = if committed { resolve(Some("committed"),Some((true,false,true))) }
                else { resolve(Some("aborted"),Some((false,true,false))) };
            journal.reconcile(&root,proof).unwrap();
            assert!(Journal::read(&dir,job).unwrap().is_none());
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
            for (obj,id) in journal.objects.iter().zip(original) {
                let path = root.join(&obj.key);
                assert_eq!(obj.check(&path).unwrap(), committed.then_some(id));
                if committed { fs::remove_file(path).unwrap(); }
            }
            fs::remove_dir(dir).unwrap();
            fs::remove_dir(root).unwrap();
        }
    }

    #[test]
    fn t09_journal_precommit_crash_and_interrupted_cleanup_are_idempotent() {
        let (root,job) = published();
        let journal = reload(&root,job);
        // The uncommitted transaction has a durable published pair. Do not
        // clean if any reference or contradiction remains.
        for proof in [resolve(Some("aborted"),Some((false,true,true))),
            resolve(Some("committed"),Some((false,true,false))),resolve(Some("aborted"),None)] {
            assert!(journal.reconcile(&root,proof).is_err());
        }
        let first = root.join(&journal.objects[0].key);
        let second = root.join(&journal.objects[1].key);
        assert!(first.is_file() && second.is_file());
        // Crash after removing one public link, before removing the witnesses.
        fs::remove_file(first).unwrap();
        reload(&root,job).reconcile(&root,Some(Resolution::Aborted)).unwrap();
        assert!(!second.exists());
        let dir = directory(&root).unwrap();
        assert!(Journal::read(&dir,job).unwrap().is_none());
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn t09_journal_does_not_delete_replaced_file_even_with_identical_bytes() {
        let (root,job) = published();
        let journal = reload(&root,job);
        let owned = root.join(&journal.objects[0].key);
        let replaced = root.join(&journal.objects[1].key);
        fs::remove_file(&replaced).unwrap();
        create(&replaced,b"synthetic signed").unwrap();
        for proof in [Resolution::Committed,Resolution::Aborted] {
            assert!(journal.reconcile(&root,Some(proof)).is_err());
            assert!(owned.exists() && replaced.exists());
            assert!(Journal::read(&directory(&root).unwrap(),job).unwrap().is_some());
        }
        fs::remove_file(replaced).unwrap();
        journal.reconcile(&root,Some(Resolution::Aborted)).unwrap();
        fs::remove_dir(directory(&root).unwrap()).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
