-- One ordered scheduling hint, never a claim. The caller owns the shared
-- admission lock. Live leases of *all* consumers reduce available capacity.
WITH busy AS MATERIALIZED (
    SELECT w.company_id,j.lease_until
    FROM fiscal_jobs j LEFT JOIN fiscal_work w ON w.id=j.id
    WHERE j.result IS NULL AND j.lease_until>statement_timestamp()
), served AS MATERIALIZED (
    SELECT o.company_id, d.origin_consumer_id AS app, max(a.started_at) AS latest
    FROM fiscal_attempts a JOIN fiscal_tls_orders o ON o.job_id=a.job_id
    JOIN fiscal_documents d ON d.id=o.document_id AND d.company_id=o.company_id
    WHERE o.route='SIMULATOR_TLS' AND o.association_id IS NOT NULL
    GROUP BY o.company_id,d.origin_consumer_id
), cohort AS (
    SELECT w.tenant_id,w.company_id,doc.origin_consumer_id AS app,
           j.id,j.phase,j.lease_version,j.owner_id IS NOT NULL AS recovery,
           least(j.run_at,coalesce(j.review_until,w.created_at+
                make_interval(secs=>(j.policy->>'AGE')::int))) AS due
    FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id
    JOIN fiscal_documents doc ON doc.id=w.document_id AND doc.company_id=w.company_id
    WHERE w.environment='SANDBOX' AND j.result IS NULL AND w.company_id<>$1
      AND NOT(w.company_id=ANY($2::uuid[]))
