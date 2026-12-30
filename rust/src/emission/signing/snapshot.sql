-- Versions live only for this attempt. xmin is a short-lived change detector
-- under row locks, never the persistent lease fence or a cross-cluster ID.
-- An unrelated document may advance a series. Its stable identity and the
-- allocation of this precise number must still be valid on every pass.
SELECT jsonb_build_array(
    d.xmin::text, k.xmin::text, t.xmin::text, a.xmin::text, c.xmin::text, i.xmin::text,
    p.xmin::text, s.id, h.xmin::text, f.xmin::text,
    (SELECT jsonb_agg(jsonb_build_array(id, revision) ORDER BY id)
       FROM (SELECT id, xmin::text AS revision FROM company_economic_activities
             WHERE tenant_id=d.tenant_id AND company_id=d.company_id ORDER BY id FOR SHARE) acts),
    (SELECT b.xmin::text FROM fiscal_branches b WHERE b.id=p.branch_id
        AND b.company_id=d.company_id AND b.tenant_id=d.tenant_id AND b.environment=d.environment FOR SHARE),
    (SELECT tr.xmin::text FROM fiscal_terminals tr WHERE tr.id=p.terminal_id AND tr.branch_id=p.branch_id
        AND tr.tenant_id=d.tenant_id AND tr.environment=d.environment FOR SHARE),
    (SELECT src.xmin::text FROM fiscal_documents src WHERE src.id=d.source_fiscal_document_id
        AND src.company_id=d.company_id AND src.tenant_id=d.tenant_id AND src.environment=d.environment FOR SHARE),
    (SELECT x.xmin::text FROM fiscal_xml_artifacts x WHERE x.fiscal_document_id=d.id
        AND x.schema_version='v4.4' AND x.xml_profile_version='serializer-v1' FOR UPDATE)
), d.idempotency_key
FROM fiscal_documents d
JOIN tenants t ON t.id=d.tenant_id
JOIN companies c ON c.id=d.company_id AND c.tenant_id=d.tenant_id
JOIN api_keys k ON k.id=$2 AND k.tenant_id=t.id
JOIN api_key_companies a ON a.company_id=c.id AND a.api_key_id=k.id
JOIN fiscal_idempotency_keys i ON i.tenant_id=d.tenant_id AND i.company_id=d.company_id
    AND i.fiscal_document_id=d.id AND i.operation='fiscal-document.create.'||lower(d.type::text)
    AND i.key=d.idempotency_key AND i.request_hash=d.request_hash AND i.status='COMPLETED'
    AND (NOT $3 OR i.api_key_id=k.id)
JOIN company_fiscal_profiles f ON f.company_id=c.id AND f.tenant_id=t.id
JOIN hacienda_connections h ON h.company_id=c.id AND h.tenant_id=t.id AND h.environment=d.environment
JOIN fiscal_issuance_points p ON p.id=d.issuance_point_id AND p.tenant_id=t.id AND p.company_id=c.id
    AND p.environment=d.environment AND p.branch_code=d.branch_code AND p.terminal_code=d.terminal_code
JOIN fiscal_sequences s ON s.tenant_id=t.id AND s.company_id=c.id AND s.environment=d.environment
    AND s.branch_code=p.branch_code AND s.terminal_code=p.terminal_code AND s.document_type=d.type
    AND d.sequence_value BETWEEN 1 AND s.last_assigned
WHERE d.id=$1 AND d.environment='SANDBOX' AND d.disposed_at IS NULL
    AND d.consecutive=d.branch_code||d.terminal_code||CASE d.type WHEN 'INVOICE' THEN '01'
        WHEN 'DEBIT_NOTE' THEN '02' WHEN 'CREDIT_NOTE' THEN '03' WHEN 'TICKET' THEN '04' END
        ||lpad(d.sequence_value::text,10,'0')
    AND substring(d.clave,22,20)=d.consecutive
FOR SHARE OF i,f,h,p,s
