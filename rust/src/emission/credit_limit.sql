-- One row per fiscal identity. A submission is unique by document. Never
-- multiply a credit/debit by the number of artifacts, attempts or callbacks.
SELECT n.id,n.type::text AS kind,n.status::text AS status,n.clave,n.request_hash,
    jsonb_build_object('clave',n.clave,'consecutive',n.consecutive,
        'issueDate',to_char(n.issue_date,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
        'issuerSnapshot',n.issuer_snapshot,'receiverSnapshot',n.receiver_snapshot,
        'currency',n.currency,'exchangeRate',n.exchange_rate::text,
        'saleCondition',n.sale_condition,'creditTermDays',n.credit_term_days,
        'paymentMethod',n.payment_method,'lines',n.lines,'totals',n.totals,
        'referenceSnapshot',n.reference_snapshot) AS snapshot,
    coalesce(n.source_fiscal_document_id=i.id
        AND n.type IN ('CREDIT_NOTE','DEBIT_NOTE')
        AND n.reference_snapshot->>'documentTypeCode'='01'
        AND n.reference_snapshot->>'clave'=i.clave
        AND n.reference_snapshot->>'issueDate'=to_char(i.issue_date,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
        AND n.issuer_snapshot->>'identificationNumber'=i.issuer_snapshot->>'identificationNumber'
        AND n.receiver_snapshot=i.receiver_snapshot AND n.currency=i.currency
        AND n.exchange_rate IS NOT DISTINCT FROM i.exchange_rate
        AND (NOT (n.reference_snapshot ? 'adjustment') OR EXISTS (
            SELECT FROM fiscal_note_audit a JOIN fiscal_idempotency_keys k ON k.fiscal_document_id=a.fiscal_document_id
                AND k.company_id=a.company_id AND k.tenant_id=a.tenant_id AND k.key=n.idempotency_key
                AND k.request_hash=a.request_hash AND k.status='COMPLETED'
            WHERE a.fiscal_document_id=n.id AND a.source_document_id=i.id AND a.company_id=n.company_id
                AND a.tenant_id=n.tenant_id AND a.request_hash=n.request_hash))
        AND (s.id IS NULL OR (s.tenant_id=n.tenant_id AND s.company_id=n.company_id
            AND s.environment=n.environment AND s.document_type=n.type AND s.clave=n.clave))
        AND CASE
          WHEN n.status IN ('ACCEPTED','REJECTED') THEN
            n.disposed_at IS NULL AND s.status::text=n.status::text
            AND CASE WHEN n.status='ACCEPTED' THEN s.accepted_at IS NOT NULL AND s.rejected_at IS NULL
                ELSE s.rejected_at IS NOT NULL AND s.accepted_at IS NULL END
            AND NOT EXISTS (SELECT FROM fiscal_jobs j WHERE j.submission_id=s.id
                AND j.result IS DISTINCT FROM n.status::text AND j.result IS DISTINCT FROM 'TERMINAL')
          WHEN n.status='SUPERSEDED' THEN s.id IS NULL AND n.disposed_at IS NOT NULL
            AND btrim(n.disposed_by)<>'' AND btrim(n.disposition_reason)<>''
            AND EXISTS (SELECT FROM audit_logs a WHERE a.tenant_id=n.tenant_id AND a.company_id=n.company_id
                AND a.action='fiscal-document.unsent-disposed' AND a.resource='FiscalDocument:'||n.id::text
                AND a.event_class='FISCAL_AUDIT')
          ELSE n.disposed_at IS NULL AND (s.id IS NULL OR
            (s.status NOT IN ('ACCEPTED','REJECTED','SUPERSEDED') AND s.accepted_at IS NULL AND s.rejected_at IS NULL
             AND NOT EXISTS (SELECT FROM fiscal_jobs j WHERE j.submission_id=s.id AND j.result IN ('ACCEPTED','REJECTED'))))
        END,false) AS consistent,
    (n.status IN ('SIGNED','READY_TO_SUBMIT','ACCEPTED','REJECTED') OR s.id IS NOT NULL
        OR EXISTS (SELECT FROM fiscal_xml_artifacts x WHERE x.fiscal_document_id=n.id
            AND num_nonnulls(x.signed_xml_sha256,x.signed_xml_storage_key,x.signature_verified_at,x.signing_certificate_id)>0)
        OR EXISTS (SELECT FROM fiscal_artifacts a WHERE a.fiscal_document_id=n.id
            AND a.type='SIGNED_XML' AND a.superseded_at IS NULL)) AS signature_required,
    (SELECT x.unsigned_xml_sha256 FROM fiscal_xml_artifacts x
        WHERE x.fiscal_document_id=n.id AND x.tenant_id=n.tenant_id AND x.company_id=n.company_id
            AND x.schema_version='v4.4' AND x.xml_profile_version='serializer-v1') AS original_digest,
    (SELECT jsonb_build_object('sha256',a.sha256,'key',a.storage_key,'sizeBytes',a.size_bytes)
        FROM fiscal_artifacts a WHERE a.fiscal_document_id=n.id AND a.tenant_id=n.tenant_id AND a.company_id=n.company_id
        AND a.type='HACIENDA_RESPONSE_XML' AND a.superseded_at IS NULL
        AND a.sha256=s.response_sha256 AND a.storage_key=s.response_storage_key LIMIT 1) AS response
FROM fiscal_documents i
JOIN fiscal_documents n ON n.tenant_id=i.tenant_id AND n.company_id=i.company_id AND n.environment=i.environment
    AND (n.source_fiscal_document_id=i.id OR n.reference_snapshot->>'clave'=i.clave)
LEFT JOIN fiscal_submissions s ON s.fiscal_document_id=n.id
WHERE i.id=$1 AND i.tenant_id=$2 AND i.company_id=$3 AND i.environment='SANDBOX' AND i.type='INVOICE'
