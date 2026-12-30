FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id
-- Only tick() may reserve after acquiring the issuer lock. Every unexpired
-- lease contributes its own admission limit until release or expiry.
LEFT JOIN (
    SELECT a.company_id, count(*) AS occupied, min(a.lease_until) AS first_release,
           min(coalesce((a.policy->>'CONCURRENCY')::int,1)) AS ceiling
    FROM fiscal_work a
    WHERE ($1::uuid IS NULL OR a.company_id=$1) AND a.environment='SANDBOX'
      AND a.lease_until>statement_timestamp()
    GROUP BY a.company_id
) slots ON slots.company_id=w.company_id
CROSS JOIN LATERAL (
    SELECT coalesce(j.review_until,w.created_at+make_interval(secs=>coalesce((w.policy->>'AGE')::int,86400)))
        AS review_at,
        j.owner_id IS NOT NULL OR coalesce(slots.occupied,0) <
          least(slots.ceiling,coalesce((j.policy->>'CONCURRENCY')::int,1)) AS has_slot
) gate
CROSS JOIN LATERAL (SELECT gate.review_at <= statement_timestamp() AS too_old) age
WHERE ($1::uuid IS NULL OR w.company_id=$1) AND w.environment='SANDBOX' AND j.result IS NULL
  AND coalesce(j.policy->>'transport','SIMULATOR_HTTP')=$2
  AND ($2='SIMULATOR_HTTP' OR EXISTS (
      SELECT FROM fiscal_tls_orders x WHERE x.job_id=j.id AND x.route=$2
      AND x.company_id=w.company_id AND x.tenant_id=w.tenant_id AND w.clave=x.clave AND (
        (x.receiver_message_id=w.receiver_message_id
          AND w.kind IN ('RECEIVER_ACCEPT','RECEIVER_PARTIAL','RECEIVER_REJECT')
          AND w.sequence=x.receiver_sequence
          AND (($2='SIMULATOR_TLS' AND x.idempotency_key LIKE 'sim-mr-%')
               OR ($2='STAG' AND x.idempotency_key=$3 AND x.idempotency_key LIKE 'rust-mr-%'))
          AND (w.phase='PREPARE_MR' OR EXISTS (SELECT FROM receiver_artifacts a
              WHERE a.message_id=x.receiver_message_id AND a.kind='SIGNED_XML' AND a.sha256=x.signed_sha256)))
        OR (w.document_id=x.document_id AND w.signed_digest=x.signed_sha256
      AND (($2='STAG' AND w.kind IN ('INVOICE','TICKET','CREDIT_NOTE','DEBIT_NOTE') AND x.idempotency_key=$3)
        OR ($2='SIMULATOR_TLS' AND x.idempotency_key LIKE CASE w.kind
          WHEN 'INVOICE' THEN 'sim-cobros-%' WHEN 'TICKET' THEN 'sim-te-%' WHEN 'CREDIT_NOTE' THEN 'sim-nc-%'
          WHEN 'DEBIT_NOTE' THEN 'sim-nd-%' END))))))
  -- Only pre-07 native jobs may lack an admission snapshot.
  AND (j.legacy_job IS NULL OR j.policy IS NOT NULL)
