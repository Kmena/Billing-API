//! Local signing boundary. No HTTP input can specify arbitrary XML, secret
//! references or the recipient. Only pending, previously authorized orders.
mod engine;
pub(in crate::emission) use engine::{authority,verify_supplier};
mod evidence;
mod preparation;
#[cfg(feature = "lab")]
mod split;
pub(super) use evidence::{check_original, save_response, stored_response};
pub(super) use storage::Publication;
mod storage;
mod receiver_lease;
mod receiver_journal;
pub(super) use receiver_journal::{pending as mr_pending, recover as recover_mr};
pub(super) use receiver_lease::ReceiverLease;
use super::*;
use storage::File;

#[cfg(not(feature = "lab"))]
pub(super) fn preflight_xml(key: &str, digest: &str) -> Result<Vec<u8>> {
    File::verified(key, digest, None)
}
use tokio::sync::Semaphore;
use xml::Kind;

static SLOTS: Semaphore = Semaphore::const_new(2);
type Identity = (String, String);

async fn identity(db: &mut PgConnection, tenant: Uuid, target: Target) -> Result<Identity> {
    sqlx::query_as(
        "SELECT identification_number, CASE identification_type WHEN 'FISICA' THEN '01'
        WHEN 'JURIDICA' THEN '02' WHEN 'DIMEX' THEN '03' WHEN 'NITE' THEN '04' END
        FROM companies WHERE id=$1 AND tenant_id=$2 AND status='ACTIVE' FOR SHARE",
    )
    .bind(target.company)
    .bind(tenant)
    .fetch_optional(db)
    .await?
    .ok_or_else(missing)
}

async fn audit(
    db: &mut PgConnection,
    tenant: Uuid,
    target: Target,
    actor: Option<Uuid>,
    action: &str,
    id: Uuid,
    code: &str,
) -> Result<()> {
    lab_probe!("prepare.audit",execute, sqlx::query("INSERT INTO audit_logs(id,tenant_id,company_id,api_key_id,actor,action,resource,event_class,metadata)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,'FISCAL_AUDIT',$7)")
        .bind(tenant).bind(target.company).bind(actor)
        .bind(actor.map_or_else(||"billing-worker".to_owned(),|id|format!("api-key:{id}")))
        .bind(action).bind(id.to_string()).bind(json!({"result":code,"environment":target.environment.name()}))
        .execute(db).await)?;
    Ok(())
}

/// Provisioner-only boundary, never mounted on the M2M router. Secrets must
/// already exist at the v1 references for this company and fingerprint.
pub async fn activate(pool: &PgPool, tenant: Uuid, target: Target, fp: &str) -> Result<Uuid> {
    let mut tx = pool.begin().await?;
    match activate_in(&mut tx,tenant,target,fp).await {
        Ok(id) => {
            tx.commit().await?;
            Ok(id)
        }
        Err(err) => {
            tx.rollback().await?;
            let mut db=pool.acquire().await?;
            audit(&mut db,tenant,target,None,"fiscal-certificate.activation-rejected",target.company,&err.code).await?;
            Err(err)
        }
    }
}

/// Frozen maintenance owns the outer transaction. Never commit a certificate
/// or its activation audit independently from the rest of a replacement.
pub async fn activate_in(tx:&mut sqlx::Transaction<'_,sqlx::Postgres>,tenant:Uuid,target:Target,fp:&str)->Result<Uuid> {
    if !matches!(target.environment, Environment::Sandbox) {
        return Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"));
    }
    let _slot = SLOTS.acquire().await.unwrap();
    sqlx::query("SELECT id FROM companies WHERE id=$1 AND tenant_id=$2 FOR UPDATE")
        .bind(target.company)
        .bind(tenant)
        .execute(&mut **tx)
        .await?;
    let company = identity(&mut **tx, tenant, target).await?;
    let metadata = engine::process(target, fp, &company, None).await?;
    let env = target.environment.name();
    let previous:Option<(Uuid,Option<String>)>=sqlx::query_as("SELECT id,fingerprint_sha256 FROM fiscal_signing_certificates
        WHERE tenant_id=$1 AND company_id=$2 AND environment::text=$3 AND status='ACTIVE' FOR UPDATE")
        .bind(tenant).bind(target.company).bind(env).fetch_optional(&mut **tx).await?;
    if let Some((id, old)) = &previous {
        if old.as_deref() == Some(fp) {
            return Ok(*id);
        }
        sqlx::query("UPDATE fiscal_signing_certificates SET status='REPLACED',updated_at=timezone('UTC',clock_timestamp()) WHERE id=$1")
            .bind(id).execute(&mut **tx).await?;
    }
    let base = format!("fiscal-certs/{}/{}", target.company, env.to_lowercase());
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO fiscal_signing_certificates(id,tenant_id,company_id,environment,status,certificate_type,
        certificate_secret_reference,password_secret_reference,fingerprint_sha256,serial_number,subject_name,issuer_name,
        valid_from,valid_to,extracted_identity_number,extracted_identity_type,active_from,updated_at)
        VALUES($1,$2,$3,$4::text::"HaciendaEnvironment",'ACTIVE','HACIENDA_CRYPTOGRAPHIC_KEY',
        $5,$6,$7,$8::jsonb->>'serial',$8::jsonb->>'subject',$8::jsonb->>'issuer',($8::jsonb->>'from')::timestamp,($8::jsonb->>'to')::timestamp,
        $9,$10,timezone('UTC',clock_timestamp()),timezone('UTC',clock_timestamp()))"#)
        .bind(id).bind(tenant).bind(target.company).bind(env)
        .bind(format!("{base}/cert-{fp}")).bind(format!("{base}/pin-{fp}")).bind(fp)
        .bind(metadata).bind(company.0).bind(company.1).execute(&mut **tx).await?;
    if let Some((old, _)) = previous {
        sqlx::query("UPDATE fiscal_signing_certificates SET replaced_by_id=$1 WHERE id=$2")
            .bind(id)
            .bind(old)
            .execute(&mut **tx)
            .await?;
        audit(
            &mut **tx,
            tenant,
            target,
            None,
            "fiscal-certificate.replaced",
            old,
            "REPLACED",
        )
        .await?;
    }
    audit(
        &mut **tx,
        tenant,
        target,
        None,
        "fiscal-certificate.activated",
        id,
        "ACTIVE",
    )
    .await?;
    Ok(id)
}

pub struct Signed {
    pub bytes: Vec<u8>,
    pub certificate: Uuid,
    pub digest: String,
}

#[derive(Clone, Copy)]
pub(super) struct Document {
    pub(super) tenant: Uuid,
    pub(super) target: Target,
    pub(super) id: Uuid,
    pub(super) kind: Kind,
}
impl Document {
    fn mr(self) -> bool {
        matches!(self.kind, Kind::Accept | Kind::Partial | Kind::Reject)
    }
    fn ty(self) -> &'static str {
        self.kind.operation("").policy().2.unwrap()
    }
    async fn lock(self, db: &mut PgConnection) -> Result<(String, String)> {
        let sql = if self.mr() {
            "SELECT invoice_key,receiver_sequence FROM receiver_messages WHERE id=$1 AND tenant_id=$2
            AND company_id=$3 AND environment::text=$4 AND 'RECEIVER_'||decision=$5 FOR UPDATE"
        } else {
            "SELECT clave,consecutive FROM fiscal_documents WHERE id=$1 AND tenant_id=$2
            AND company_id=$3 AND environment::text=$4 AND type::text=$5 AND disposed_at IS NULL FOR UPDATE"
        };
        lab_probe!("prepare.lock",fetch_optional, sqlx::query_as(sql)
            .bind(self.id)
            .bind(self.tenant)
            .bind(self.target.company)
            .bind(self.target.environment.name())
            .bind(self.ty())
            .fetch_optional(db)
            .await)?
            .ok_or_else(missing)
    }
}

/// Sign once. A retry resolves the stored bytes after authorization even if
/// the original certificate is no longer active.
pub async fn sign(
    pool: &PgPool,
    headers: &HeaderMap,
    target: Target,
    kind: Kind,
    id: Uuid,
) -> Result<Signed> {
    let key = auth::authenticate(headers, pool)
        .await
        .map_err(|e| Denied::new(e.status().as_u16(), e.code))?;
    authorized_sign(pool, key, target, kind, id, None).await
}

#[cfg(any(feature = "lab", test))]
fn split_selected(kind: Kind, mode: Option<&str>, simulated: bool) -> Result<bool> {
    match mode {
        None | Some("atomic") => Ok(false),
        Some("split") if cfg!(feature = "lab") && simulated => Ok(kind == Kind::Invoice),
        _ => Err(Denied::new(403, "FISCAL_ISSUANCE_BLOCKED")),
    }
}

#[test]
fn split_requires_explicit_simulated_lab_invoice() {
    for kind in [
        Kind::Invoice, Kind::Ticket, Kind::CreditNote, Kind::DebitNote,
        Kind::Accept, Kind::Partial, Kind::Reject,
    ] {
        for mode in [None, Some("atomic")] {
            assert!(matches!(split_selected(kind, mode, true), Ok(false)));
            assert!(matches!(split_selected(kind, mode, false), Ok(false)));
        }
        for mode in ["", "SPLIT", "split ", "other"] {
            assert!(split_selected(kind, Some(mode), true).is_err());
        }
        assert!(split_selected(kind, Some("split"), false).is_err());
        let chosen = split_selected(kind, Some("split"), true);
        if cfg!(feature = "lab") {
            assert_eq!(chosen.unwrap(), kind == Kind::Invoice);
        } else {
            assert!(chosen.is_err());
        }
    }
}

pub(super) async fn sign_request(
    pool: &PgPool,
    proof: auth::VerifiedRequest<'_>,
    target: Target,
    kind: Kind,
    id: Uuid,
) -> Result<Signed> {
    #[cfg(feature = "lab")]
    {
        let mode = std::env::var_os("BILLING_LAB_PREPARE");
        let setting = mode.as_ref().map(|v| v.to_str()
            .ok_or_else(|| Denied::new(403, "FISCAL_ISSUANCE_BLOCKED"))).transpose()?;
        if split_selected(kind, setting, delivery::simulation())? {
            return split::run(pool, &proof, target, kind, id).await;
        }
    }
    sign_locked(pool, &proof.key, Some(&proof), target, kind, id, None).await
}

pub(super) async fn authorized_sign(
    pool: &PgPool,
    key: auth::Key,
    target: Target,
    kind: Kind,
    id: Uuid,
    lease: Option<&ReceiverLease<'_>>,
) -> Result<Signed> {
    sign_locked(pool, &key, None, target, kind, id, lease).await
}

// The initial grant and any new artifacts are provisional. Release their
// transaction before recording its replacement decision in autocommit.
async fn reject_publication(
    pool: &PgPool,
    tx: sqlx::Transaction<'_, sqlx::Postgres>,
    files: Publication,
    event: Event,
    doc: Document,
    denial: Denied,
) -> Result<Signed> {
    tx.rollback().await?;
    drop(files);
    let mut db = pool.acquire().await?;
    event.record_document_denial(
        &mut db, doc.target, doc.kind.operation(""), doc.id, &denial,
    ).await?;
    Err(denial)
}

async fn locked_grant(
    db: &mut PgConnection,
    key: &auth::Key,
    proof: Option<&auth::VerifiedRequest<'_>>,
    target: Target,
    kind: Kind,
    event: &mut Event,
) -> Result<Allowed> {
    let op = kind.operation("");
    // Acquire the existing locks before checking the request's binding. Scope
    // is read in the next statement so a blocked lock sees current grants.
    let locked = sqlx::query_as::<_, auth::LockedKey>(
        "SELECT k.id,k.key_prefix,k.key_hash,k.tenant_id,k.environment::text,k.integration_profile,
        k.status='REVOKED' OR k.revoked_at IS NOT NULL,
        k.status='EXPIRED' OR coalesce(k.expires_at<=clock_timestamp(),false)
        FROM api_keys k JOIN tenants t ON t.id=k.tenant_id
        JOIN api_key_companies a ON a.api_key_id=k.id JOIN companies c ON c.id=a.company_id AND c.tenant_id=t.id
        WHERE k.id=$1 AND c.id=$2 FOR SHARE OF c,t,k,a")
        .bind(key.id).bind(target.company).fetch_optional(&mut *db).await?;
    let current = access::authorize(db, key, target, op, event).await;
    match (proof, locked) {
        (Some(request), Some(row)) => request.recheck(&row)
            .map_err(|e| Denied::new(e.status().as_u16(), e.code))
            .and(current),
        (_, None) if current.is_ok() => Err(Denied::new(403, "API_KEY_COMPANY_NOT_AUTHORIZED")),
        _ => current,
    }
}

async fn sign_locked(
    pool: &PgPool,
    key: &auth::Key,
    proof: Option<&auth::VerifiedRequest<'_>>,
    target: Target,
    kind: Kind,
    id: Uuid,
    lease: Option<&ReceiverLease<'_>>,
) -> Result<Signed> {
    let _slot = SLOTS.acquire().await.unwrap();
    let mut tx = pool.begin().await?;
    let mut event = Event::new();
    let op = kind.operation("");
    let grant = locked_grant(&mut tx, key, proof, target, kind, &mut event).await;
    event.record(&mut tx, target, op, &grant).await?;
    let allowed = match grant {
        Ok(a) => a,
        Err(e) => {
            tx.commit().await?;
            return Err(e);
        }
    };
    finish_locked(pool,tx,event,allowed,Signer::Standard(key,proof.is_some()),target,kind,id,lease).await
}

#[cfg(all(feature="lab",feature="lab-multi"))]
pub(super) async fn prepare_invoice(
    pool:&PgPool, proof:auth::InvoiceApplicant<'_>, id:Uuid,
) -> Result<Signed> {
lab_span!("http.prepare");
    if std::env::var_os("BILLING_LAB_PREPARE").is_some_and(|mode|mode!="atomic") {
        return Err(Denied::new(403,"FISCAL_ISSUANCE_BLOCKED"));
    }
    let _slot=lab_probe!("prepare.permit",op, SLOTS.acquire().await).unwrap();
    let mut tx=lab_probe!("begin.prepare",op, pool.begin().await)?;
    let mut event=Event::new();
    let owner=invoice_scope::Owner::bind(&mut tx,proof,None,id,invoice_scope::Purpose::Prepare,&mut event).await?;
    finish_locked(pool,tx,event,owner.allowed(),Signer::Owner(&owner),owner.target,Kind::Invoice,id,None).await
}

enum Signer<'a> {
    Standard(&'a auth::Key,bool),
    #[cfg(all(feature="lab",feature="lab-multi"))]
    Owner(&'a invoice_scope::Owner<'a>),
}

impl Signer<'_> {
    async fn check(
        &self,tx:&mut sqlx::Transaction<'_,sqlx::Postgres>,doc:Document,event:&mut Event,
    ) -> Result<()> {
        match self {
            Self::Standard(key,_)=>access::authorize(tx,key,doc.target,doc.kind.operation(""),event).await.map(|_|()),
            #[cfg(all(feature="lab",feature="lab-multi"))]
            Self::Owner(owner)=>owner.check(tx).await,
        }
    }
}

async fn finish_locked(
    pool:&PgPool, mut tx:sqlx::Transaction<'_,sqlx::Postgres>, mut event:Event, allowed:Allowed,
    signer:Signer<'_>, target:Target, kind:Kind, id:Uuid, lease:Option<&ReceiverLease<'_>>,
) -> Result<Signed> {
lab_span!("prepare.locked");
#[cfg(feature="lab-multi")]
crate::activation::identify(id,target.company,None);
    let actor=allowed.actor;
    let doc = Document {
        tenant: allowed.tenant,
        target,
        id,
        kind,
    };
    if let Some(lease) = lease {
        lease.lock(&mut tx, doc, actor).await?;
    }
    doc.lock(&mut tx).await?;
    delivery::permit::document(&mut tx,id,actor,doc.mr()).await?;
    let status = doc.preparation_status(&mut tx, true).await?;
    let mut files = if lease.is_some() { Publication::staged() } else { Publication::default() };
    if let Some(stored) = doc.existing(&mut tx).await? {
        if !matches!(signer,Signer::Standard(_,false)) {
            // Freshness can expire while waiting for the document row.
            if let Err(denial) = signer.check(&mut tx, doc, &mut event).await {
                return reject_publication(pool, tx, files, event, doc, denial).await;
            }
        }
        delivery::permit::signature(&mut tx,id,&stored,false).await?;
        doc.promote_verified_credit(&mut tx, status).await?;
        if let Some(lease) = lease {
            lease.advance(tx, &mut files, &stored.digest).await?;
        } else {
            lab_probe!("commit.existing",op, tx.commit().await)?;
        }
        return Ok(stored);
    }
    let result = doc
        .generate(&mut tx, allowed, &mut event, &mut files, status, lease, &signer)
        .await;
    match result {
        Ok(data) => {
            if let Err(denial) = signer.check(&mut tx, doc, &mut event).await {
                return reject_publication(pool, tx, files, event, doc, denial).await;
            }
            delivery::permit::signature(&mut tx,id,&data,true).await?;
            audit(
                &mut tx,
                doc.tenant,
                target,
                Some(actor),
                "fiscal-xml.signed",
                id,
                "VERIFIED",
            )
            .await?;
            if let Some(lease) = lease {
                lease.advance(tx, &mut files, &data.digest).await?;
                return Ok(data);
            }
            let xid = files.seal(&mut tx).await?;
            if let Err(err) = lab_probe!("commit.prepare",op, tx.commit().await) {
                if let Ok(mut connection) = pool.acquire().await {
                    files.resolve(&mut connection, &xid).await;
                }
                return Err(err.into());
            }
            Ok(data)
        }
        Err(err) => {
            tx.rollback().await?;
            if err.code == "PREPARATION_LEASE_LOST" { return Err(err); }
            let mut db = pool.acquire().await?;
            audit(
                &mut db,
                doc.tenant,
                target,
                Some(actor),
                "fiscal-xml.signing-rejected",
                id,
                &err.code,
            )
            .await?;
            Err(err)
        }
    }
}

impl Document {
    async fn generate(
        self,
        db: &mut sqlx::Transaction<'_,sqlx::Postgres>,
        allowed: Allowed,
        event: &mut Event,
        files: &mut Publication,
        status: &'static str,
        lease: Option<&ReceiverLease<'_>>,
        _signer:&Signer<'_>,
    ) -> Result<Signed> {
    lab_span!("prepare.generate");
        let company = identity(db, self.tenant, self.target).await?;
        let (certificate,fp):(Uuid,String)=lab_probe!("prepare.certificate",fetch_optional, sqlx::query_as("SELECT id,coalesce(fingerprint_sha256,'') FROM fiscal_signing_certificates
            WHERE tenant_id=$1 AND company_id=$2 AND environment::text=$3 AND status='ACTIVE' FOR SHARE")
            .bind(self.tenant).bind(self.target.company).bind(self.target.environment.name()).fetch_optional(&mut **db)
            .await)?.ok_or_else(||Denied::new(422,"ACTIVE_CERTIFICATE_MISSING"))?;
        let (_, rendered) = match _signer {
            Signer::Standard(..)=>xml::render(db,allowed,self.target,self.kind,self.id,event).await?,
            #[cfg(all(feature="lab",feature="lab-multi"))]
            Signer::Owner(owner)=>{
                let secrets=access::invoice_lab::issuer::check(&owner.grant).await;
                lab_probe!("prepare.render",op, xml::render_with(db,allowed,self.target,self.kind,self.id,event,&secrets).await)?
            }
        };
        if self.mr() {
            let supplier = rendered
                .supplier
                .ok_or_else(|| Denied::new(422, "SUPPLIER_SIGNATURE_MISSING"))?;
            engine::verify_supplier(&supplier).await?;
        }
        let original = rendered.bytes;
        let prior = self.prior(db, &original).await?;
        lab_probe!("prepare.xsd",op, xml::validation::validate(self.kind, &original).await)?;
        self.check_reference_age(db).await?;
        let output=match _signer {
            Signer::Standard(..)=>engine::process(self.target,&fp,&company,Some(&original)).await?,
            #[cfg(all(feature="lab",feature="lab-multi"))]
            Signer::Owner(owner)=>{
                let material=access::invoice_lab::issuer::for_signer(&owner.grant,&fp).await
                    .ok_or_else(||Denied::new(422,"FISCAL_SIGNING_CERTIFICATE_SECRET_UNAVAILABLE"))?;
                owner.check(db).await?;
                lab_probe!("prepare.sign",op, engine::process_material(material,&fp,&company,Some(&original)).await)?
            }
        };
        let signed = text(&output, "signed")?;
        lab_probe!("prepare.signed_xsd",op, xml::validation::signed(self.kind, signed).await)?;
        let valid: bool = lab_probe!("prepare.validity",fetch_one, sqlx::query_scalar(
            "SELECT timezone('UTC',clock_timestamp())<least(valid_to,$2::text::timestamp)
            FROM fiscal_signing_certificates WHERE id=$1",
        )
        .bind(certificate)
        .bind(text(&output, "to")?)
        .fetch_one(&mut **db)
        .await)?;
        if !valid {
            return Err(Denied::new(422, "CERTIFICATE_EXPIRED"));
        }
        if let Some(lease) = lease {
            lease.check(db).await?;
        }
        let unsigned = match prior {
            Some(previous) => previous,
            None => files.store(original.as_bytes())?,
        };
        let file = files.store(signed.as_bytes())?;
        self.persist(db, &file, Some((certificate, &unsigned, status)))
            .await?;
        Ok(Signed {
            certificate,
            bytes: signed.as_bytes().to_vec(),
            digest: file.digest,
        })
    }
}
pub use evidence::record_response;
pub(super) use evidence::{Output, read};
