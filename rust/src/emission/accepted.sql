SELECT s.id
FROM fiscal_submissions s
JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=s.fiscal_document_id
    AND x.tenant_id=s.tenant_id AND x.company_id=s.company_id AND x.document_type=s.document_type
    AND x.environment=s.environment AND x.signed_xml_sha256=s.signed_xml_sha256
    AND x.signed_xml_storage_key=s.signed_xml_storage_key
JOIN fiscal_documents d ON d.id=s.fiscal_document_id AND d.clave=s.clave
    AND d.status='ACCEPTED' AND d.disposed_at IS NULL
JOIN companies c ON c.id=s.company_id AND c.tenant_id=s.tenant_id
    AND c.identification_number=d.issuer_snapshot->>'identificationNumber'
    AND c.identification_type::text=d.issuer_snapshot->>'identificationType'
WHERE s.fiscal_document_id=$1 AND s.tenant_id=$2 AND s.company_id=$3 AND s.environment='SANDBOX'
    AND s.document_type='INVOICE' AND s.status='ACCEPTED' AND x.schema_version='v4.4'
    AND x.xml_profile_version='serializer-v1' AND x.unsigned_xml_sha256=$4 AND s.signed_xml_sha256=$5
    AND x.signing_certificate_id=$6
FOR SHARE OF s,x,d
