-- Recheck the previously verified hash and all grants together.
SELECT k.tenant_id, CASE
    WHEN k.key_hash <> $2 OR k.status <> 'ACTIVE' OR k.revoked_at IS NOT NULL
      OR k.expires_at <= clock_timestamp() THEN 'API_KEY_INVALID'
    WHEN k.integration_profile IS NOT NULL AND k.integration_profile <> 'inventori-fiscal-v1'
      THEN 'INTEGRATION_PROFILE_NOT_AUTHORIZED'
    WHEN t.status <> 'ACTIVE' THEN 'TENANT_INACTIVE'
    WHEN NOT coalesce($5 = ANY(k.scopes), false)
      OR ($6::text IS NOT NULL AND NOT coalesce($6 = ANY(k.scopes), false))
      THEN 'INSUFFICIENT_SCOPE'
    WHEN NOT ((k.environment = 'TEST' AND $4 = 'SANDBOX') OR
              (k.environment = 'LIVE' AND $4 = 'PRODUCTION'))
      THEN 'API_KEY_ENVIRONMENT_NOT_AUTHORIZED'
    WHEN c.id IS NULL THEN 'API_KEY_COMPANY_NOT_AUTHORIZED'
    WHEN c.status <> 'ACTIVE' THEN 'COMPANY_INACTIVE'
    ELSE 'ALLOWED' END
FROM api_keys k
JOIN tenants t ON t.id = k.tenant_id
LEFT JOIN api_key_companies a ON a.api_key_id = k.id AND a.company_id = $3
LEFT JOIN companies c ON c.id = a.company_id AND c.tenant_id = k.tenant_id
WHERE k.id = $1
