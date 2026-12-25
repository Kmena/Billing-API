SELECT a.api_key_id,a.source_document_id,a.request_hash,l.correlation_id::uuid,x.unsigned_xml_sha256
FROM fiscal_documents d
JOIN fiscal_note_audit a ON a.tenant_id=d.tenant_id AND a.company_id=d.company_id
    AND a.fiscal_document_id=d.id AND a.source_document_id=d.source_fiscal_document_id AND a.request_hash=d.request_hash
JOIN audit_logs l ON l.company_id=d.company_id AND l.tenant_id=d.tenant_id AND l.api_key_id=a.api_key_id
    AND l.resource=d.id::text AND l.action=CASE d.type WHEN 'CREDIT_NOTE' THEN 'credit-note.create' ELSE 'debit-note.create' END
JOIN fiscal_documents s ON s.id=d.source_fiscal_document_id AND s.tenant_id=d.tenant_id
    AND s.company_id=d.company_id AND s.environment=d.environment AND s.type='INVOICE'
    AND s.status='ACCEPTED' AND s.disposed_at IS NULL AND s.clave=d.reference_snapshot->>'clave'
    AND to_char(s.issue_date,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')=d.reference_snapshot->>'issueDate'
    AND s.receiver_snapshot=d.receiver_snapshot AND s.currency=d.currency
    AND s.issuer_snapshot->>'identificationNumber'=d.issuer_snapshot->>'identificationNumber'
    AND s.issuer_snapshot->>'identificationType'=d.issuer_snapshot->>'identificationType'
    AND s.exchange_rate IS NOT DISTINCT FROM d.exchange_rate AND s.sale_condition=d.sale_condition
    AND s.credit_term_days IS NOT DISTINCT FROM d.credit_term_days AND s.payment_method IS NOT DISTINCT FROM d.payment_method
    AND s.branch_code=d.branch_code AND s.terminal_code=d.terminal_code
LEFT JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=d.id AND x.schema_version='v4.4'
    AND x.xml_profile_version='serializer-v1'
WHERE d.id=$1 AND d.tenant_id=$2 AND d.company_id=$3 AND d.type::text=$4 AND d.environment='SANDBOX'
    AND d.disposed_at IS NULL AND d.reference_snapshot->>'documentTypeCode'='01'
    AND (d.status='READY_FOR_XML' OR (x.unsigned_xml_sha256 IS NOT NULL AND x.document_type=d.type))
FOR SHARE OF s,d
