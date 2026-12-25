-- One historical artifact with deterministic bytes and an unclaimed REQUESTED submission.
INSERT INTO fiscal_xml_artifacts (id,tenant_id,company_id,fiscal_document_id,environment,document_type,
    schema_version,xml_profile_version,signed_xml_storage_key,signed_xml_sha256,signing_certificate_id,
    xsd_validation_status,signature_verified_at,updated_at)
SELECT gen_random_uuid(),d.tenant_id,d.company_id,d.id,d.environment,d.type,'4.4','lab','sample.xml',
    '154037571a471adb62d6c30e614964a24b7abf30fe044d04cb88bb7d9a0fd2c2',c.id,'VALID',now(),now()
FROM fiscal_documents d JOIN fiscal_signing_certificates c ON c.company_id=d.company_id AND c.environment=d.environment
WHERE d.idempotency_key='historical';

INSERT INTO fiscal_artifacts(id,tenant_id,company_id,fiscal_document_id,type,storage_key,sha256,content_type,size_bytes)
SELECT gen_random_uuid(),tenant_id,company_id,fiscal_document_id,'SIGNED_XML',signed_xml_storage_key,signed_xml_sha256,'application/xml',9
FROM fiscal_xml_artifacts WHERE signed_xml_sha256 IS NOT NULL;

INSERT INTO fiscal_submissions(id,tenant_id,company_id,fiscal_document_id,environment,document_type,
    clave,signed_xml_sha256,signed_xml_storage_key,updated_at)
SELECT gen_random_uuid(),x.tenant_id,x.company_id,d.id,x.environment,x.document_type,
    d.clave,x.signed_xml_sha256,x.signed_xml_storage_key,now()
FROM fiscal_xml_artifacts x JOIN fiscal_documents d ON d.id=x.fiscal_document_id
WHERE d.idempotency_key='historical';

INSERT INTO fiscal_sequences(id,tenant_id,company_id,environment,branch_code,terminal_code,document_type,next_value,updated_at)
SELECT gen_random_uuid(),p.tenant_id,p.company_id,p.environment,p.branch_code,p.terminal_code,
    k::"FiscalDocumentType",1,now() FROM fiscal_issuance_points p
    CROSS JOIN (VALUES('INVOICE'),('CREDIT_NOTE'),('DEBIT_NOTE')) t(k)
WHERE p.environment='SANDBOX'
ON CONFLICT DO NOTHING;
