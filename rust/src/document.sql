-- Revalidate the verified key, assignment, tenant and document together.
-- Only public columns cross the database boundary, and only on success.
WITH checked AS (
    SELECT k.id AS key_id, d.id AS document_id, CASE
        WHEN k.status <> 'ACTIVE' OR k.revoked_at IS NOT NULL
          OR k.expires_at < timezone('UTC', clock_timestamp())
          OR k.integration_profile = 'billing-consumer-v2' THEN 'invalid'
        WHEN d.id IS NULL OR c.id IS NULL OR t.status <> 'ACTIVE' OR c.status <> 'ACTIVE' THEN 'missing'
        WHEN (k.environment = 'TEST' AND d.environment <> 'SANDBOX')
          OR (k.environment = 'LIVE' AND d.environment <> 'PRODUCTION') THEN 'environment'
        WHEN d.type IN ('CREDIT_NOTE', 'DEBIT_NOTE') THEN 'blocked'
        WHEN NOT coalesce((CASE d.type WHEN 'INVOICE' THEN 'invoices:read' ELSE 'tickets:read' END)
          = ANY(k.scopes), false) THEN 'scope'
        WHEN a.api_key_id IS NULL THEN 'unassigned'
        ELSE 'allowed' END AS decision
    FROM api_keys k
    JOIN tenants t ON t.id = k.tenant_id
    LEFT JOIN fiscal_documents d ON d.id = $1 AND d.tenant_id = k.tenant_id
    LEFT JOIN companies c ON c.id = d.company_id AND c.tenant_id = k.tenant_id
    LEFT JOIN api_key_companies a ON a.api_key_id = k.id AND a.company_id = c.id
    WHERE k.id = $2 AND k.key_hash = $3
)
SELECT decision, CASE WHEN decision = 'allowed' THEN jsonb_build_object(
    'id', d.id, 'tenantId', d.tenant_id, 'companyId', d.company_id,
    'environment', d.environment, 'type', d.type, 'status', d.status,
    'issuancePointId', d.issuance_point_id, 'branchCode', d.branch_code,
    'terminalCode', d.terminal_code, 'sequenceValue', d.sequence_value::text,
    'consecutive', d.consecutive, 'clave', d.clave, 'situation', d.situation,
    'issueDate', to_char(d.issue_date, 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
    'issuerSnapshot', d.issuer_snapshot, 'receiverSnapshot', d.receiver_snapshot,
    'currency', d.currency, 'exchangeRate', trim_scale(d.exchange_rate)::text,
    'saleCondition', d.sale_condition, 'creditTermDays', d.credit_term_days,
    'paymentMethod', d.payment_method, 'lines', d.lines, 'totals', d.totals,
    'idempotencyKey', d.idempotency_key, 'sourceFiscalDocumentId', d.source_fiscal_document_id,
    'referenceSnapshot', d.reference_snapshot,
    'disposedAt', to_char(d.disposed_at, 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
    'disposedBy', d.disposed_by, 'dispositionReason', d.disposition_reason,
    'supersededByFiscalDocumentId', d.superseded_by_fiscal_document_id,
    'createdAt', to_char(d.created_at, 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
    'updatedAt', to_char(d.updated_at, 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
    'originConsumerId', d.origin_consumer_id, 'originAssociationId', d.origin_association_id
) END
FROM checked LEFT JOIN fiscal_documents d ON d.id = checked.document_id AND decision = 'allowed'
