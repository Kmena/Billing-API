SELECT jsonb_build_object(
    'order',m.order_body,'requestHash',m.request_hash,'total',m.total::text,'tax',m.tax::text,
    'decision',m.decision,'reason',m.reason,'invoiceKey',m.invoice_key,
    'issuancePointId',m.issuance_point_id,'sequence',m.receiver_sequence,
    'confirmed',to_char(m.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"')
)
FROM receiver_messages m JOIN fiscal_issuance_points p
    ON p.id=m.issuance_point_id AND p.company_id=m.company_id AND p.tenant_id=m.tenant_id
    AND p.environment=m.environment AND p.branch_code||p.terminal_code=left(m.receiver_sequence,8)
WHERE m.id=$1 AND m.tenant_id=$2 AND m.company_id=$3 AND m.environment::text=$4
    AND 'RECEIVER_'||m.decision=$5 AND m.delivery_status='QUEUED'
    AND EXISTS (SELECT FROM fiscal_jobs j WHERE j.receiver_message_id=m.id
        AND j.phase='PREPARE_MR' AND j.result IS NULL)
