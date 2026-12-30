GROUP BY w.company_id
)
SELECT company_id,wake_ms FROM turns
ORDER BY greatest(wake_ms,0), company_id <= $4::uuid, company_id
LIMIT 1
