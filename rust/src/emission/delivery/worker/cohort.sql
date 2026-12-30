-- No pilot, receiver messages, corrections, or STAG fallback in this cohort.
AND w.kind='INVOICE' AND w.receiver_message_id IS NULL AND j.legacy_job IS NULL
AND j.phase IN ('TOKEN','VALIDATE','POST','QUERY')
AND j.policy->>'transport'='SIMULATOR_TLS' AND j.policy->>'single'='true'
AND EXISTS (
    SELECT FROM fiscal_tls_orders o
    JOIN fiscal_documents d ON d.id=o.document_id AND d.company_id=o.company_id
      AND d.tenant_id=o.tenant_id AND d.origin_association_id=o.association_id
      AND d.type='INVOICE' AND d.environment='SANDBOX' AND d.disposed_at IS NULL
      AND d.clave=o.clave AND d.idempotency_key=o.idempotency_key
    JOIN billing_lab_grants g ON g.tenant_id=d.tenant_id AND g.company_id=d.company_id
      AND g.association_id=d.origin_association_id AND g.consumer_id=d.origin_consumer_id
      AND g.environment=d.environment AND g.actor=j.actor_id AND d.issuance_point_id=ANY(g.point_ids)
    JOIN api_keys k ON k.id=g.actor AND 'invoices:write'=ANY(k.scopes) AND 'invoices:read'=ANY(k.scopes)
    JOIN fiscal_idempotency_keys_v2 i ON i.tenant_id=d.tenant_id AND i.association_id=g.association_id
      AND i.environment=d.environment AND i.operation='CREATE_INVOICE' AND i.key=d.idempotency_key
      AND i.request_hash=d.request_hash AND i.request_hash_version='billing-rust.fe.v1'
      AND i.fiscal_document_id=d.id AND i.state='COMMITTED'
    WHERE o.job_id=j.id AND o.route='SIMULATOR_TLS' AND o.document_id=w.document_id
      AND o.signed_sha256=w.signed_digest AND o.idempotency_key LIKE 'sim-cobros-%'
      AND g.operations @> ARRAY['transport','emit','read_own']
)
