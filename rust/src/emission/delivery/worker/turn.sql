-- BA-01 serial issuer rotation. The SQL clock and lease rule match reserve.sql.
WITH turns AS (
SELECT w.company_id,ceil(1000*extract(epoch FROM min(
    greatest(j.lease_until,least(gate.review_at,j.run_at),slots.release_at)
) - statement_timestamp()))::bigint AS wake_ms
FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id
CROSS JOIN (
    SELECT max(lease_until) AS release_at FROM fiscal_jobs
    WHERE result IS NULL AND lease_until>statement_timestamp()
) slots
CROSS JOIN LATERAL (
    SELECT coalesce(j.review_until,w.created_at+make_interval(secs=>coalesce((j.policy->>'AGE')::int,86400)))
        AS review_at
) gate
WHERE w.environment='SANDBOX' AND j.result IS NULL AND w.company_id<>$1
