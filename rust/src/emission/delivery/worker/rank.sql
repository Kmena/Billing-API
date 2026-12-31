), candidates AS (
    SELECT c.*,h.latest AS app_turn,i.last_turn,ceil(1000*extract(epoch FROM
        greatest(c.due,own.free_at,capacity.free_at)-statement_timestamp()))::bigint AS wake_ms
    FROM cohort c
    LEFT JOIN served h ON h.company_id=c.company_id AND h.app=c.app
    LEFT JOIN (SELECT company_id,max(latest) AS last_turn FROM served GROUP BY company_id) i
        ON i.company_id=c.company_id
    LEFT JOIN (SELECT company_id,max(lease_until) AS free_at FROM busy GROUP BY company_id) own
        ON own.company_id=c.company_id
    CROSS JOIN (SELECT CASE WHEN count(*) >= $3 THEN min(lease_until) END AS free_at FROM busy) capacity
)
SELECT tenant_id,company_id,app,id,phase,lease_version,wake_ms
FROM candidates
-- Only ready rows compete. Resume missed leases, then the least recently
-- served issuer and application. Successful admissions survive a restart.
ORDER BY greatest(wake_ms,0),recovery DESC,last_turn NULLS FIRST,company_id,
         app_turn NULLS FIRST,due,id LIMIT 1
