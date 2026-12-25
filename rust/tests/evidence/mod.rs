//! Historical evidence in the disposable test container. The source fixture
//! is used only to seed storage. Every verification resolves the persisted key.
use super::{A, TENANT, snapshot};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub struct Evidence {
    root: PathBuf,
    original: Value,
}

async fn read(db: &mut PgConnection, root: &Path) -> Result<Value, &'static str> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
           'document',d.id,'key',a.storage_key,'size',a.size_bytes,'artifact',a.sha256,
           'xml',x.signed_xml_sha256,'submission',s.signed_xml_sha256,
           'certificate',c.id,'fingerprint',c.fingerprint_sha256)
         FROM fiscal_documents d JOIN fiscal_artifacts a ON a.fiscal_document_id=d.id
          AND a.tenant_id=d.tenant_id AND a.company_id=d.company_id
          AND a.type='SIGNED_XML' AND a.superseded_at IS NULL
         JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=d.id
          AND x.tenant_id=d.tenant_id AND x.company_id=d.company_id
          AND x.environment=d.environment AND x.document_type=d.type
          AND x.signed_xml_storage_key=a.storage_key
         JOIN fiscal_submissions s ON s.fiscal_document_id=d.id
          AND s.tenant_id=d.tenant_id AND s.company_id=d.company_id
          AND s.environment=d.environment AND s.document_type=d.type AND s.clave=d.clave
          AND s.signed_xml_storage_key=a.storage_key AND s.status='REQUESTED' AND s.attempt_count=0
         JOIN fiscal_signing_certificates c ON c.id=x.signing_certificate_id
          AND c.tenant_id=d.tenant_id AND c.company_id=d.company_id AND c.environment=d.environment
          AND c.fingerprint_sha256 IS NOT NULL
         WHERE d.id=$1 AND d.tenant_id=$2 AND d.company_id=$3 AND d.environment='SANDBOX'
          AND d.type='INVOICE' AND d.idempotency_key='historical'",
    )
    .bind(Uuid::parse_str(&std::env::var("QX_ID").unwrap()).unwrap())
    .bind(Uuid::parse_str(TENANT).unwrap())
    .bind(Uuid::parse_str(A).unwrap())
    .fetch_all(db)
    .await
    .unwrap();
    let [record] = rows.as_slice() else {
        return Err("broken link");
    };
    let key = record["key"].as_str().ok_or("key")?;
    if Path::new(key).file_name() != Some(key.as_ref()) {
        return Err("key");
    }
    let bytes = fs::read(root.join(key)).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "missing",
        _ => "unreadable",
    })?;
    if bytes.len() != 9 || record["size"] != bytes.len() {
        return Err("size");
    }
    let hash = format!("{:x}", Sha256::digest(&bytes));
    if ["artifact", "xml", "submission"]
        .iter()
        .any(|field| record[*field] != hash)
    {
        return Err("digest");
    }
    Ok(record.clone())
}

impl Evidence {
    pub async fn seed(db: &PgPool) -> Self {
        let root = std::env::temp_dir().join(format!("billing-vd-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let source = Path::new("tests/sample.xml");
        assert_eq!(
            fs::copy(source, root.join(source.file_name().unwrap())).unwrap(),
            9
        );
        let original = read(&mut db.acquire().await.unwrap(), &root).await.unwrap();
        println!("VD before migration: read 9 bytes, 3 matching digests, certificate linked");
        Self { root, original }
    }

    pub async fn verify(&self, db: &PgPool, phase: &str) {
        let current = read(&mut db.acquire().await.unwrap(), &self.root)
            .await
            .unwrap();
        assert_eq!(current, self.original);
        println!(
            "VD {phase}: read 9 bytes, 3 matching digests, same document, key and certificate"
        );
    }

    pub async fn negatives(&self, db: &PgPool) {
        let before = snapshot(db).await;
        let key = self.original["key"].as_str().unwrap();
        let path = self.root.join(key);
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(
            read(&mut db.acquire().await.unwrap(), &self.root).await,
            Err("missing")
        );
        let mut altered = original.clone();
        altered[1] ^= 1;
        fs::write(&path, altered).unwrap();
        assert_eq!(
            read(&mut db.acquire().await.unwrap(), &self.root).await,
            Err("digest")
        );
        fs::write(&path, original).unwrap();
        assert_eq!(snapshot(db).await, before);
        self.verify(db, "restored bytes").await;

        for statement in [
            "UPDATE fiscal_artifacts SET storage_key='broken.xml' WHERE type='SIGNED_XML'",
            "UPDATE fiscal_xml_artifacts x SET signing_certificate_id=(
                SELECT id FROM fiscal_signing_certificates WHERE company_id<>x.company_id
                AND environment=x.environment LIMIT 1) WHERE x.signing_certificate_id IS NOT NULL",
        ] {
            let mut tx = db.begin().await.unwrap();
            assert_eq!(
                sqlx::query(statement)
                    .execute(&mut *tx)
                    .await
                    .unwrap()
                    .rows_affected(),
                1
            );
            assert_eq!(read(&mut tx, &self.root).await, Err("broken link"));
            tx.rollback().await.unwrap();
        }
        assert_eq!(snapshot(db).await, before);
        self.verify(db, "restored metadata").await;
        println!(
            "VD rejected missing, altered same-size, broken reference and different certificate"
        );
    }

    pub fn cleanup(self) {
        fs::remove_file(self.root.join(self.original["key"].as_str().unwrap())).unwrap();
        fs::remove_dir(&self.root).unwrap();
        assert!(!self.root.exists());
        println!("VD temporary storage released");
    }
}
