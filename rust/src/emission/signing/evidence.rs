use super::*;

impl Document {
    /// The document lock serializes preparation. Inspect the v1 attempt
    /// before touching credentials or publishing a replacement.
    pub(super) async fn prior(self, db: &mut PgConnection, original: &str) -> Result<Option<File>> {
        if self.mr() {
            return Ok(None);
        }
        let mismatch = || conflict("FISCAL_XML_EVIDENCE_MISMATCH");
        let rows=lab_probe!("evidence.prior",fetch_all, sqlx::query("SELECT x.unsigned_xml_storage_key,x.unsigned_xml_sha256,
            (x.tenant_id=$2 AND x.company_id=$3 AND x.environment::text=$4 AND x.document_type::text=$5
             AND x.signed_xml_storage_key IS NULL AND x.signed_xml_sha256 IS NULL
             AND x.signature_verified_at IS NULL AND x.signing_certificate_id IS NULL) AS resumable
            FROM fiscal_xml_artifacts x WHERE x.fiscal_document_id=$1 AND x.schema_version='v4.4'
                AND x.xml_profile_version='serializer-v1' FOR UPDATE")
            .bind(self.id).bind(self.tenant).bind(self.target.company).bind(self.target.environment.name())
            .bind(self.ty()).fetch_all(&mut *db).await)?;
        if lab_probe!("evidence.prior_check",fetch_one, sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM fiscal_artifacts WHERE fiscal_document_id=$1
            AND type='SIGNED_XML' AND superseded_at IS NULL)",
        )
        .bind(self.id)
        .fetch_one(db)
        .await)?
        {
            return Err(mismatch());
        }
        let [row] = rows.as_slice() else {
            return if rows.is_empty() {
                Ok(None)
            } else {
                Err(mismatch())
            };
        };
        if !row.try_get::<bool, _>("resumable")? {
            return Err(mismatch());
        }
        let key: Option<String> = row.try_get("unsigned_xml_storage_key")?;
        let digest: Option<String> = row.try_get("unsigned_xml_sha256")?;
        match (key, digest) {
            (None, None) => Ok(None),
            (Some(key), Some(digest)) => {
                let previous = File {
                    key,
                    digest,
                    size: original.len() as i32,
                };
                if previous.read().map_err(|_| mismatch())? != original.as_bytes() {
                    return Err(mismatch());
                }
                Ok(Some(previous))
            }
            _ => Err(mismatch()),
        }
    }

    pub(in crate::emission) async fn existing(
        self,
        db: &mut PgConnection,
    ) -> Result<Option<Signed>> {
        let query = if self.mr() {
            "SELECT a.signing_certificate_id,a.storage_key,a.sha256,a.size_bytes
            FROM receiver_artifacts a JOIN fiscal_signing_certificates c ON c.id=a.signing_certificate_id
            AND c.tenant_id=a.tenant_id AND c.company_id=a.company_id AND c.environment=a.environment
            WHERE a.message_id=$1 AND a.tenant_id=$2 AND a.company_id=$3 AND a.environment::text=$4 AND a.kind='SIGNED_XML'"
        } else {
            "SELECT x.signing_certificate_id,a.storage_key,a.sha256,a.size_bytes
            FROM fiscal_artifacts a JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=a.fiscal_document_id
            AND x.tenant_id=a.tenant_id AND x.company_id=a.company_id AND x.signed_xml_storage_key=a.storage_key
            AND x.signed_xml_sha256=a.sha256 AND x.xsd_validation_status='VALID' AND x.signature_verified_at IS NOT NULL
            JOIN fiscal_signing_certificates c ON c.id=x.signing_certificate_id AND c.tenant_id=x.tenant_id
            AND c.company_id=x.company_id AND c.environment=x.environment
            WHERE a.fiscal_document_id=$1 AND a.tenant_id=$2 AND a.company_id=$3 AND x.environment::text=$4
            AND a.type='SIGNED_XML' AND a.superseded_at IS NULL"
        };
        let row: Option<(Uuid, String, String, i32)> = lab_probe!("evidence.existing",fetch_optional, sqlx::query_as(query)
            .bind(self.id)
            .bind(self.tenant)
            .bind(self.target.company)
            .bind(self.target.environment.name())
            .fetch_optional(db)
            .await)?;
        row.map(|(certificate, key, digest, size)| {
            let file = File { key, digest, size };
            Ok(Signed {
                certificate,
                bytes: file.read()?,
                digest: file.digest,
            })
        })
        .transpose()
    }

    pub(super) async fn persist(
        self,
        db: &mut PgConnection,
        file: &File,
        signature: Option<(Uuid, &File, &'static str)>,
    ) -> Result<()> {
        let ty = if signature.is_some() {
            "SIGNED_XML"
        } else {
            "HACIENDA_RESPONSE_XML"
        };
        if self.mr() {
            sqlx::query(r#"INSERT INTO receiver_artifacts(id,tenant_id,company_id,environment,message_id,
                kind,storage_key,sha256,size_bytes,signing_certificate_id,unsigned_xml_storage_key,unsigned_xml_sha256)
                VALUES(gen_random_uuid(),$1,$2,$3::text::"HaciendaEnvironment",$4,$5,$6,$7,$8,$9,$10,$11)"#)
                .bind(self.tenant).bind(self.target.company).bind(self.target.environment.name()).bind(self.id)
                .bind(ty).bind(&file.key).bind(&file.digest).bind(file.size)
                .bind(signature.map(|s|s.0)).bind(signature.map(|s|&s.1.key)).bind(signature.map(|s|&s.1.digest))
                .execute(db).await?;
            return Ok(());
        }
        if let Some((certificate, unsigned, status)) = signature {
            let saved=lab_probe!("evidence.xml",execute, sqlx::query("INSERT INTO fiscal_xml_artifacts AS x(id,tenant_id,company_id,fiscal_document_id,environment,
                document_type,schema_version,xml_profile_version,unsigned_xml_storage_key,unsigned_xml_sha256,
                signed_xml_storage_key,signed_xml_sha256,xsd_validation_status,xsd_validated_at,signing_certificate_id,
                signature_profile,signature_algorithm,digest_algorithm,canonicalization_method,signed_at,signature_verified_at,
                processing_attempt_count,updated_at)
                SELECT gen_random_uuid(),tenant_id,company_id,id,environment,type,'v4.4','serializer-v1',$2,$3,$4,$5,
                'VALID',ts,$6,'XAdES-EPES','http://www.w3.org/2001/04/xmldsig-more#rsa-sha256',
                'http://www.w3.org/2001/04/xmlenc#sha256','http://www.w3.org/2001/10/xml-exc-c14n#',ts,ts,1,ts
                FROM fiscal_documents CROSS JOIN (SELECT timezone('UTC',clock_timestamp()) AS ts) t WHERE id=$1
                ON CONFLICT (tenant_id,company_id,fiscal_document_id,schema_version,xml_profile_version)
                DO UPDATE SET unsigned_xml_storage_key=excluded.unsigned_xml_storage_key,
                    unsigned_xml_sha256=excluded.unsigned_xml_sha256,signed_xml_storage_key=excluded.signed_xml_storage_key,
                    signed_xml_sha256=excluded.signed_xml_sha256,xsd_validation_status='VALID',
                    xsd_validated_at=excluded.xsd_validated_at,xsd_validation_errors='[]'::jsonb,
                    signing_certificate_id=excluded.signing_certificate_id,signature_profile=excluded.signature_profile,
                    signature_algorithm=excluded.signature_algorithm,digest_algorithm=excluded.digest_algorithm,
                    canonicalization_method=excluded.canonicalization_method,signed_at=excluded.signed_at,
                    signature_verified_at=excluded.signature_verified_at,processing_attempt_count=x.processing_attempt_count+1,
                    updated_at=excluded.updated_at,last_error_code=NULL,last_error_message=NULL
                WHERE x.environment=excluded.environment AND x.document_type=excluded.document_type
                    AND x.signed_xml_storage_key IS NULL AND x.signed_xml_sha256 IS NULL
                    AND x.signature_verified_at IS NULL AND x.signing_certificate_id IS NULL
                    AND ((x.unsigned_xml_storage_key IS NULL AND x.unsigned_xml_sha256 IS NULL) OR
                     (x.unsigned_xml_storage_key=excluded.unsigned_xml_storage_key AND x.unsigned_xml_sha256=excluded.unsigned_xml_sha256))")
                .bind(self.id).bind(&unsigned.key).bind(&unsigned.digest).bind(&file.key).bind(&file.digest)
                .bind(certificate).execute(&mut *db).await)?;
            if saved.rows_affected() != 1 {
                return Err(conflict("FISCAL_XML_EVIDENCE_MISMATCH"));
            }
            lab_probe!("evidence.update",execute, sqlx::query(
                r#"UPDATE fiscal_documents SET status=$2::text::"FiscalDocumentStatus",
                updated_at=timezone('UTC',clock_timestamp()) WHERE id=$1"#,
            )
            .bind(self.id)
            .bind(status)
            .execute(&mut *db)
            .await)?;
        }
        lab_probe!("evidence.artifact",execute, sqlx::query(r#"INSERT INTO fiscal_artifacts(id,tenant_id,company_id,fiscal_document_id,type,storage_key,sha256,content_type,size_bytes)
            VALUES(gen_random_uuid(),$1,$2,$3,$4::text::"FiscalArtifactType",$5,$6,'application/xml',$7)"#)
            .bind(self.tenant).bind(self.target.company).bind(self.id).bind(ty).bind(&file.key).bind(&file.digest)
            .bind(file.size).execute(db).await)?;
        Ok(())
    }
}

impl Document {
    async fn artifacts(self, db: &mut PgConnection) -> Result<Vec<Value>> {
        sqlx::query_scalar(if self.mr(){
            "SELECT jsonb_build_object('type',kind,'key',storage_key,'sizeBytes',size_bytes,'sha256',sha256,'id',id)
             FROM receiver_artifacts WHERE message_id=$1 AND tenant_id=$2 AND company_id=$3 AND environment::text=$4 ORDER BY created_at"
        }else{
            "SELECT jsonb_build_object('id',a.id,'fiscalDocumentId',d.id,'type',a.type,'contentType',a.content_type,
            'sizeBytes',a.size_bytes,'sha256',a.sha256,'key',a.storage_key,'templateId',NULL,'rendererVersion',NULL,
            'createdAt',to_char(a.created_at,'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'),
            'externalFilename',d.clave||CASE WHEN a.type='SIGNED_XML' THEN '.xml' ELSE '_respuesta.xml' END)
            FROM fiscal_artifacts a JOIN fiscal_documents d ON d.id=a.fiscal_document_id AND d.tenant_id=a.tenant_id
            AND d.company_id=a.company_id WHERE d.id=$1 AND d.tenant_id=$2 AND d.company_id=$3 AND d.environment::text=$4
            AND a.type IN ('SIGNED_XML','HACIENDA_RESPONSE_XML') AND a.superseded_at IS NULL
            AND a.content_type IN ('application/xml','text/xml') AND a.template_id IS NULL AND a.renderer_version IS NULL ORDER BY a.created_at"
        }).bind(self.id).bind(self.tenant).bind(self.target.company).bind(self.target.environment.name())
            .fetch_all(db).await.map_err(Into::into)
    }
}

/// Worker-only boundary. The trusted result must name the exact operation
/// identity, including the buyer's consecutive (never inferred from the FE).
pub async fn record_response(
    db: &mut PgConnection,
    tenant: Uuid,
    target: Target,
    kind: Kind,
    id: Uuid,
    sequence: &str,
    xml: &str,
) -> Result<()> {
    use sqlx::Connection;
    let mut tx = db.begin().await?;
    let doc = Document {
        tenant,
        target,
        id,
        kind,
    };
    let mut files = Publication::default();
    let xid = match save_response(&mut tx, &mut files, doc, sequence, xml).await {
        Ok(()) => files.seal(&mut tx).await?,
        Err(error) => {
            // The caller retains the connection. Flush the rollback before
            // returning so a rejected response cannot leave a pending row lock.
            tx.rollback().await?;
            return Err(error);
        }
    };
    if let Err(err) = tx.commit().await {
        files.resolve(db, &xid).await;
        return Err(err.into());
    }
    Ok(())
}

pub(in crate::emission) async fn save_response(
    db: &mut PgConnection,
    files: &mut Publication,
    doc: Document,
    sequence: &str,
    xml: &str,
) -> Result<()> {
    let Document {
        tenant, target, id, ..
    } = doc;
    let (clave, stored) = doc.lock(db).await?;
    if !matches!(target.environment, Environment::Sandbox)
        || sequence != stored
        || !access::invoice_xml_allowed(xml)
        || doc.existing(db).await?.is_none()
    {
        return Err(conflict("FISCAL_RESPONSE_MISMATCH"));
    }
    let accepted:bool=lab_probe!("evidence.xmltable",fetch_one, sqlx::query_scalar("SELECT EXISTS(SELECT FROM XMLTABLE(
        XMLNAMESPACES ('https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeHacienda' AS h),
        '/h:MensajeHacienda[count(h:Clave)=1 and count(h:Mensaje)=1 and count(h:NumeroConsecutivoReceptor)<=1]'
        PASSING CASE WHEN xml_is_well_formed_document($1) THEN xmlparse(document $1) END
        COLUMNS clave text PATH 'h:Clave[count(node())=1]/text()',decision text PATH 'h:Mensaje[count(node())=1]/text()',
        seq text PATH 'h:NumeroConsecutivoReceptor') h WHERE h.clave=$2 AND h.decision IN ('1','2','3')
        AND (h.seq IS NULL OR h.seq=$3))").bind(xml).bind(clave).bind(sequence).fetch_one(&mut *db).await)?;
    if !accepted {
        return Err(conflict("FISCAL_RESPONSE_MISMATCH"));
    }
    if let Some(previous) = doc
        .artifacts(db)
        .await?
        .iter()
        .find(|a| a["type"] == "HACIENDA_RESPONSE_XML")
    {
        if object(previous)?.read()? != xml.as_bytes() {
            return Err(conflict("FISCAL_RESPONSE_CONFLICT"));
        }
    } else {
        doc.persist(db, &files.store(xml.as_bytes())?, None).await?;
        audit(
            db,
            tenant,
            target,
            None,
            "fiscal-response.stored",
            id,
            "STORED",
        )
        .await?;
    }
    Ok(())
}

pub(in crate::emission) fn check_original(key: &str, digest: &str) -> Result<()> {
    File::verified(key, digest, None).map(|_| ())
}

pub(in crate::emission) fn stored_response(value: &Value) -> Result<String> {
    String::from_utf8(object(value)?.read()?)
        .ok()
        .filter(|xml| access::invoice_xml_allowed(xml))
        .ok_or_else(|| conflict("FISCAL_RESPONSE_MISMATCH"))
}

fn object(value: &Value) -> Result<File> {
    Ok(File {
        key: text(value, "key")?.to_owned(),
        digest: text(value, "sha256")?.to_owned(),
        size: value["sizeBytes"]
            .as_i64()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(missing)?,
    })
}

pub(in crate::emission) enum Output {
    Index(Vec<Value>),
    Download(String, Vec<u8>),
}
pub(in crate::emission) async fn read(
    pool: &PgPool,
    headers: &HeaderMap,
    target: Target,
    resource: &str,
    id: Uuid,
    selector: Option<&str>,
) -> Result<Output> {
    let (op, kind) = match resource {
        "invoices" => (Operation::ReadInvoiceArtifact, Kind::Invoice),
        "tickets" if delivery::secure() => (Operation::ReadTicket, Kind::Ticket),
        "credit-notes" => (Operation::ReadCreditArtifact, Kind::CreditNote),
        "debit-notes" => (Operation::ReadDebitArtifact, Kind::DebitNote),
        "receiver-messages" => (Operation::ReadReceiverMessage, Kind::Accept),
        _ => return Err(missing()),
    };
    #[cfg(all(feature="lab",feature="lab-multi"))]
    if resource=="invoices" && access::invoice_lab::enabled() && !delivery::permitted(target.company) {
        let purpose=if selector.is_some() { invoice_scope::Purpose::Download } else { invoice_scope::Purpose::List };
        let (mut tx,owner)=invoice_scope::Owner::open(pool,headers,target,id,purpose,&mut Event::new()).await?;
        let answer=read_owned(&mut tx,owner.allowed(),target,kind,id,selector).await?;
        owner.check(&mut tx).await?;
        tx.commit().await?;
        return Ok(answer);
    }
    let key = auth::authenticate(headers, pool)
        .await
        .map_err(|e| Denied::new(e.status().as_u16(), e.code))?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let mut event = Event::new();
    let result = access::authorize(&mut tx, &key, target, op, &mut event).await;
    event.record(&mut tx, target, op, &result).await?;
    let grant = match result {
        Ok(g) => g,
        Err(e) => {
            tx.commit().await?;
            return Err(e);
        }
    };
    let answer=read_owned(&mut tx,grant,target,kind,id,selector).await?;
    tx.commit().await?;
    Ok(answer)
}

async fn read_owned(
    mut tx:&mut PgConnection, grant:Allowed,target:Target,kind:Kind,id:Uuid,selector:Option<&str>,
) -> Result<Output> {
    let doc = Document {
        tenant: grant.tenant,
        target,
        id,
        kind,
    };
    let query=if doc.mr(){
        sqlx::query_as("SELECT invoice_key,receiver_sequence FROM receiver_messages WHERE id=$1 AND tenant_id=$2 AND company_id=$3 AND environment::text=$4")
    }else{
        sqlx::query_as("SELECT clave,consecutive FROM fiscal_documents WHERE id=$1 AND tenant_id=$2 AND company_id=$3 AND environment::text=$4 AND type::text=$5")
    }.bind(id).bind(grant.tenant).bind(target.company).bind(target.environment.name());
    let query = if doc.mr() {
        query
    } else {
        query.bind(doc.ty())
    };
    let (clave, sequence): (String, String) =
        query.fetch_optional(&mut *tx).await?.ok_or_else(missing)?;
    let mut entries = doc.artifacts(&mut tx).await?;
    let answer = if let Some(selector) = selector {
        let item = entries
            .iter()
            .find(|a| a[if doc.mr() { "type" } else { "id" }] == selector)
            .ok_or_else(missing)?;
        let filename = if doc.mr() {
            format!("{clave}-{sequence}-{}.xml", text(item, "type")?)
        } else {
            text(item, "externalFilename")?.to_owned()
        };
        let bytes = if item["type"] == "SIGNED_XML" {
            let signed = doc
                .existing(&mut tx)
                .await?
                .ok_or_else(|| Denied::new(503, "FISCAL_ARTIFACT_INTEGRITY_FAILED"))?;
            if signed.digest != text(item, "sha256")?
                || signed.bytes.len() != item["sizeBytes"].as_u64().unwrap_or_default() as usize
            {
                return Err(Denied::new(503, "FISCAL_ARTIFACT_INTEGRITY_FAILED"));
            }
            signed.bytes
        } else {
            object(item)?.read()?
        };
        audit(
            &mut tx,
            grant.tenant,
            target,
            Some(grant.actor),
            "fiscal-artifact.download",
            uuid(text(item, "id")?)?,
            "VERIFIED",
        )
        .await?;
        Output::Download(filename, bytes)
    } else {
        if doc.mr() {
            return Err(missing());
        }
        for item in &mut entries {
            item.as_object_mut().unwrap().remove("key");
        }
        Output::Index(entries)
    };
    Ok(answer)
}
