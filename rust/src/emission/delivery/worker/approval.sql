-- Lock the immutable intent and its source. The job itself is locked by
-- claim or by the fresh snapshot immediately before dispatch.
SELECT d.idempotency_key,h.secret_reference,c.fingerprint_sha256,c.id,
       jsonb_build_array(d.xmin::text,i.xmin::text,x.xmin::text,h.xmin::text,c.xmin::text)
FROM fiscal_jobs j JOIN fiscal_submissions s ON s.id=j.submission_id AND s.environment='SANDBOX'
JOIN fiscal_documents d ON d.id=s.fiscal_document_id AND d.tenant_id=s.tenant_id
   AND d.company_id=s.company_id AND d.environment=s.environment AND d.type=s.document_type
   AND d.type='INVOICE' AND d.clave=s.clave AND d.disposed_at IS NULL
JOIN fiscal_tls_orders o ON o.job_id=j.id AND o.document_id=d.id AND o.clave=d.clave
   AND o.tenant_id=d.tenant_id AND o.company_id=d.company_id AND o.route='SIMULATOR_TLS'
   AND o.association_id=d.origin_association_id AND o.idempotency_key=d.idempotency_key
   AND o.signed_sha256=s.signed_xml_sha256
JOIN fiscal_idempotency_keys_v2 i ON i.fiscal_document_id=d.id AND i.tenant_id=d.tenant_id
   AND i.association_id=o.association_id AND i.operation='CREATE_INVOICE' AND i.environment=d.environment
   AND i.key=d.idempotency_key AND i.request_hash=d.request_hash
   AND i.request_hash_version='billing-rust.fe.v1' AND i.state='COMMITTED'
JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=d.id AND x.tenant_id=d.tenant_id
   AND x.company_id=d.company_id AND x.environment=d.environment AND x.document_type=d.type
   AND x.signed_xml_sha256=o.signed_sha256 AND x.signed_xml_storage_key=s.signed_xml_storage_key
   AND x.signature_verified_at IS NOT NULL AND x.xsd_validation_status='VALID'
JOIN fiscal_signing_certificates c ON c.id=x.signing_certificate_id AND c.tenant_id=d.tenant_id
   AND c.company_id=d.company_id AND c.environment=d.environment
JOIN hacienda_connections h ON h.tenant_id=d.tenant_id AND h.company_id=d.company_id
   AND h.environment=d.environment AND h.status='CONNECTED'
WHERE j.id=$1 AND j.actor_id=$2 AND j.correlation_id=$3 AND j.phase=$4
  AND j.receiver_message_id IS NULL AND j.result IS NULL AND j.legacy_job IS NULL
  AND j.policy=$5 AND d.id=$6 AND d.tenant_id=$7 AND d.company_id=$8 AND d.issuance_point_id=$9
  AND d.origin_association_id=$10 AND d.origin_consumer_id=$11
  AND d.consecutive=$12 AND o.clave=$13 AND o.signed_sha256=$14
  AND EXISTS (SELECT FROM audit_logs a WHERE a.tenant_id=d.tenant_id AND a.company_id=d.company_id
      AND a.api_key_id=j.actor_id AND a.action='submission.request' AND a.resource=d.id::text
      AND a.correlation_id=j.correlation_id::text AND a.event_class='FISCAL_AUDIT')
FOR SHARE OF j,s,d,o,i,x,c,h
