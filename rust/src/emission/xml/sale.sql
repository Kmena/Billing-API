SELECT jsonb_build_object(
    'issuancePointId',d.issuance_point_id,'clave',d.clave,'consecutive',d.consecutive,
    'issueDate',to_char(d.issue_date,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
    'issuerSnapshot',d.issuer_snapshot,'receiverSnapshot',d.receiver_snapshot,
    'currency',d.currency,'exchangeRate',d.exchange_rate::text,'saleCondition',d.sale_condition,
    'creditTermDays',d.credit_term_days,'paymentMethod',d.payment_method,'lines',d.lines,
    'totals',d.totals,'referenceSnapshot',d.reference_snapshot
)
FROM fiscal_documents d JOIN companies c ON c.id=d.company_id AND c.tenant_id=d.tenant_id
    AND c.identification_number=d.issuer_snapshot->>'identificationNumber'
JOIN fiscal_issuance_points p ON p.id=d.issuance_point_id AND p.tenant_id=d.tenant_id
    AND p.company_id=d.company_id AND p.environment=d.environment
    AND p.branch_code||p.terminal_code=left(d.consecutive,8)
LEFT JOIN fiscal_documents src ON src.id=d.source_fiscal_document_id AND src.company_id=d.company_id
    AND src.tenant_id=d.tenant_id AND src.environment=d.environment AND src.type='INVOICE'
    AND src.status='ACCEPTED' AND src.disposed_at IS NULL
    AND src.clave=d.reference_snapshot->>'clave' AND src.receiver_snapshot=d.receiver_snapshot
    AND src.issuer_snapshot->>'identificationNumber'=c.identification_number
    AND to_char(src.issue_date,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')=d.reference_snapshot->>'issueDate'
WHERE d.id=$1 AND d.tenant_id=$2 AND d.company_id=$3 AND d.environment::text=$4 AND d.type::text=$5
    AND (d.status='READY_FOR_XML' OR (d.type IN ('INVOICE','TICKET') AND d.status IN ('XML_GENERATED','SIGNED','XML_VALIDATED')
        AND EXISTS (SELECT FROM fiscal_xml_artifacts x WHERE x.fiscal_document_id=d.id
            AND x.tenant_id=d.tenant_id AND x.company_id=d.company_id AND x.environment=d.environment
            AND x.document_type=d.type AND x.schema_version='v4.4' AND x.xml_profile_version='serializer-v1')))
    AND d.disposed_at IS NULL AND (d.type IN ('INVOICE','TICKET') OR src.id IS NOT NULL)
    AND NOT EXISTS (SELECT FROM fiscal_xml_artifacts a WHERE a.fiscal_document_id=d.id
        AND a.signed_xml_storage_key IS NOT NULL)
