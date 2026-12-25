-- An inquiry can trust the transmitted identity even when the current
-- amounts are inconsistent. A new issue must also match the exact amount.
SELECT x.unsigned_xml_storage_key, x.unsigned_xml_sha256
FROM fiscal_documents d
JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=d.id AND x.tenant_id=d.tenant_id
    AND x.company_id=d.company_id AND x.environment=d.environment AND x.document_type=d.type
    AND x.schema_version='v4.4' AND x.xml_profile_version='serializer-v1'
    AND x.xsd_validation_status='VALID' AND x.signature_verified_at IS NOT NULL
    AND x.unsigned_xml_storage_key IS NOT NULL AND x.unsigned_xml_sha256 IS NOT NULL
    AND x.signed_xml_sha256=$5 AND x.signing_certificate_id=$6
JOIN fiscal_artifacts a ON a.fiscal_document_id=d.id AND a.tenant_id=d.tenant_id
    AND a.company_id=d.company_id AND a.type='SIGNED_XML' AND a.superseded_at IS NULL
    AND a.storage_key=x.signed_xml_storage_key AND a.sha256=x.signed_xml_sha256
LEFT JOIN fiscal_submissions s ON s.fiscal_document_id=d.id
CROSS JOIN XMLTABLE('/*' PASSING XMLPARSE(DOCUMENT $7) COLUMNS
    root text PATH 'local-name(.)',
    clave text PATH '*[local-name()="Clave"]',
    sequence text PATH '*[local-name()="NumeroConsecutivo"]',
    seller text PATH '*[local-name()="Emisor"]/*[local-name()="Identificacion"]/*[local-name()="Numero"]',
    buyer text PATH '*[local-name()="Receptor"]/*[local-name()="Identificacion"]/*[local-name()="Numero"]',
    source_key text PATH '*[local-name()="InformacionReferencia"]/*[local-name()="Numero"]',
    source_code text PATH '*[local-name()="InformacionReferencia"]/*[local-name()="Codigo"]',
    other_code text PATH '*[local-name()="InformacionReferencia"]/*[local-name()="CodigoReferenciaOTRO"]',
    reason text PATH '*[local-name()="InformacionReferencia"]/*[local-name()="Razon"]',
    total text PATH '*[local-name()="ResumenFactura"]/*[local-name()="TotalComprobante"]'
) z
WHERE d.id=$1 AND d.tenant_id=$2 AND d.company_id=$3 AND d.environment='SANDBOX' AND d.type::text=$4
    AND z.root=CASE WHEN d.type='CREDIT_NOTE' THEN 'NotaCreditoElectronica' ELSE 'NotaDebitoElectronica' END
    AND z.clave=d.clave AND z.sequence=d.consecutive
    AND z.seller=d.issuer_snapshot->>'identificationNumber' AND z.buyer=d.receiver_snapshot->>'identificationNumber'
    AND z.source_key=d.reference_snapshot->>'clave' AND z.source_code=d.reference_snapshot->>'code'
    AND z.other_code IS NOT DISTINCT FROM d.reference_snapshot->>'codeOther'
    AND z.reason=d.reference_snapshot->>'reason'
    AND NOT EXISTS (SELECT FROM fiscal_artifacts b WHERE b.fiscal_document_id=d.id
        AND b.type='SIGNED_XML' AND b.superseded_at IS NULL AND b.id<>a.id)
    AND NOT EXISTS (SELECT FROM fiscal_xml_artifacts y WHERE y.fiscal_document_id=d.id
        AND y.id<>x.id AND (y.signed_xml_sha256 IS NOT NULL OR y.signature_verified_at IS NOT NULL))
    AND (s.id IS NULL OR (s.tenant_id=d.tenant_id AND s.company_id=d.company_id
        AND s.environment=d.environment AND s.document_type=d.type AND s.clave=d.clave
        AND s.signed_xml_storage_key=x.signed_xml_storage_key AND s.signed_xml_sha256=x.signed_xml_sha256))
    AND CASE WHEN $8::text IS NULL THEN s.id IS NOT NULL
        ELSE x.unsigned_xml_sha256=$8 AND z.total=d.totals->>'totalAmount' END
