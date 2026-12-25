SELECT jsonb_build_object(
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
)
FROM fiscal_documents d
WHERE d.id=$1 AND d.tenant_id=$2 AND d.company_id=$3 AND d.environment::text=$4 AND d.type::text=$5
