SELECT w.*,j.review_limits,
    coalesce((SELECT a.http_status=401 FROM fiscal_attempts a WHERE a.job_id=j.id AND a.phase=j.phase
              ORDER BY a.lease_version DESC LIMIT 1),false) AS repeated_unauthorized,
    coalesce(w.status IN ('ACCEPTED','REJECTED','SUPERSEDED','FINISHED')
       OR w.document_status IN ('ACCEPTED','REJECTED','SUPERSEDED'),false) AS terminal,
    age.too_old,
    (SELECT count(*)::int+1 FROM fiscal_attempts a WHERE a.job_id=j.id AND a.phase=j.phase)
       +CASE w.phase WHEN 'POST' THEN w.import_posts WHEN 'QUERY' THEN w.import_queries ELSE 0 END AS phase_attempt
FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id
-- The issuer lock in tick() precedes this statement. Every unexpired
-- lease contributes its own admission limit until release or expiry.
CROSS JOIN (
    SELECT count(*) AS occupied, min(coalesce((a.policy->>'CONCURRENCY')::int,1)) AS ceiling
    FROM fiscal_work a
    WHERE a.company_id=$1 AND a.environment='SANDBOX'
      AND a.lease_until>statement_timestamp()
) slots
CROSS JOIN LATERAL (
    SELECT coalesce(j.review_until,w.created_at+make_interval(secs=>coalesce((w.policy->>'AGE')::int,86400)))
        <=statement_timestamp() AS too_old
) age
WHERE w.company_id=$1 AND w.environment='SANDBOX' AND j.result IS NULL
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
  AND (j.owner_id IS NULL OR j.lease_until<=statement_timestamp())
  -- Age review consumes no network slot and must not wait for one.
  AND (age.too_old OR (j.run_at<=statement_timestamp() AND
      -- Expiry only closes the old attempt. A new attempt needs a free
      -- slot under both the active ceiling (NULL if idle) and its own.
      (j.owner_id IS NOT NULL OR slots.occupied <
       least(slots.ceiling,coalesce((j.policy->>'CONCURRENCY')::int,1)))))
ORDER BY age.too_old DESC,j.run_at,j.id LIMIT 1 FOR UPDATE OF j SKIP LOCKED
