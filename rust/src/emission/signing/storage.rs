//! The local object store is shared with v1. Publish complete files only.
//! New keys are opaque and immutable. Old keys are resolved below the root.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

fn unavailable() -> Denied {
    Denied::new(503, "FISCAL_STORAGE_NOT_READY")
}
pub(super) fn root() -> Result<PathBuf> {
    let path = std::env::var_os("LOCAL_STORAGE_PATH").ok_or_else(unavailable)?;
    let root = fs::canonicalize(path).map_err(|_| unavailable())?;
    if !root.is_dir() || std::env::var_os("STORAGE_TYPE").is_some_and(|v| v != "local") {
        return Err(unavailable());
    }
    if let Some(marker) = std::env::var_os("LOCAL_STORAGE_REQUIRED_MARKER") {
        let path = root.join(marker);
        if !path.is_file()
            || !fs::canonicalize(path)
                .map_err(|_| unavailable())?
                .starts_with(&root)
        {
            return Err(unavailable());
        }
    }
    Ok(root)
}
pub(super) struct File {
    pub key: String,
    pub digest: String,
    pub size: i32,
}
// A transaction owns only the files it actually linked. Never take
// ownership of a file from a previous attempt or an existing storage key.
#[derive(Default)]
pub(in crate::emission) struct Publication {
    created: Vec<(PathBuf, fs::Metadata)>,
    committing: bool,
    // PREPARE_MR holds both XML objects in memory until all blocking SQL
    // (including TLS order binding) has succeeded under the same lease.
    staged: Option<Vec<(String, Vec<u8>)>>,
}

impl Publication {
    pub(super) fn staged() -> Self {
        Self { staged: Some(Vec::new()), created: Vec::new(), committing: false }
    }

    pub(super) fn receiver_objects(&mut self) -> Result<Vec<(String, Vec<u8>)>> {
        self.staged.take().ok_or_else(unavailable)
    }

    pub(super) fn store(&mut self, bytes: &[u8]) -> Result<File> {
        let key = format!("{}.xml", Uuid::new_v4());
        if let Some(staged) = &mut self.staged {
            staged.push((key.clone(), bytes.to_vec()));
            return Ok(File { key, digest: format!("{:x}", Sha256::digest(bytes)), size: bytes.len() as i32 });
        }
        self.write(key, bytes)
    }

    fn write(&mut self, key: String, bytes: &[u8]) -> Result<File> {
        let root = root()?;
        let pending = root.join(format!(".{key}.tmp"));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&pending)
            .map_err(|_| unavailable())?;
        let published = file
            .write_all(bytes)
            .and_then(|_| file.sync_all())
            .and_then(|_| file.metadata())
            .and_then(|meta| {
                let path = root.join(&key);
                fs::hard_link(&pending, &path)?;
                self.created.push((path, meta));
                Ok(())
            });
        fs::remove_file(pending).map_err(|_| unavailable())?;
        published.map_err(|_| unavailable())?;
        fs::File::open(root)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| unavailable())?;
        let object = File {
            key,
            digest: format!("{:x}", Sha256::digest(bytes)),
            size: bytes.len() as i32,
        };
        object.read()?;
        Ok(object)
    }

    // A lost COMMIT response does not establish that the transaction failed.
    // Retain files by default once COMMIT can have reached PostgreSQL.
    pub async fn seal(&mut self, db: &mut PgConnection) -> Result<String> {
        let xid = lab_probe!("files.xid",fetch_one, sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(db)
            .await)?;
        self.committing = true;
        Ok(xid)
    }

    pub async fn resolve(&mut self, db: &mut PgConnection, xid: &str) {
        let aborted =
            sqlx::query_scalar::<_, bool>("SELECT pg_xact_status($1::text::xid8)='aborted'")
                .bind(xid)
                .fetch_one(db)
                .await
                .unwrap_or(false);
        self.committing = !aborted;
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        if self.committing {
            return;
        }
        for (path, original) in &self.created {
            if fs::symlink_metadata(path).is_ok_and(|actual| {
                actual.dev() == original.dev() && actual.ino() == original.ino()
            }) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[test]
fn denied_publication_removes_only_its_own_provisional_files() {
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    fs::create_dir(&root).unwrap();
    let prior = root.join("prior.xml");
    fs::write(&prior, b"previous").unwrap();
    // Restoring an existing signature never registers it as newly created.
    drop(Publication::default());
    assert_eq!(fs::read(&prior).unwrap(), b"previous");
    let mut files = Publication::default();
    let provisional = root.join("new.xml");
    fs::write(&provisional, b"provisional").unwrap();
    files.created.push((provisional.clone(), fs::metadata(&provisional).unwrap()));
    drop(files);
    assert!(!provisional.try_exists().unwrap());
    assert_eq!(fs::read(&prior).unwrap(), b"previous");
    fs::remove_file(prior).unwrap();
    fs::remove_dir(root).unwrap();
}

impl File {
    pub fn read(&self) -> Result<Vec<u8>> {
        Self::verified(&self.key, &self.digest, Some(self.size))
    }

    // The v1 unsigned XML metadata records a key and hash but no size.
    pub(in crate::emission) fn verified(
        key: &str,
        digest: &str,
        size: Option<i32>,
    ) -> Result<Vec<u8>> {
        let root = root()?;
        let limit = size.unwrap_or(16 * 1024 * 1024);
        if !(1..=16 * 1024 * 1024).contains(&limit)
            || !Path::new(key)
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(unavailable());
        }
        let path = root.join(key);
        if fs::canonicalize(&path).map_err(|_| unavailable())? != path || !path.is_file() {
            return Err(unavailable());
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
            .map_err(|_| unavailable())?;
        if bytes.is_empty()
            || bytes.len() > limit as usize
            || size.is_some_and(|s| bytes.len() != s as usize)
            || format!("{:x}", Sha256::digest(&bytes)) != digest
        {
            return Err(Denied::new(503, "FISCAL_ARTIFACT_INTEGRITY_FAILED"));
        }
        Ok(bytes)
    }
}
