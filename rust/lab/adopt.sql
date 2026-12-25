-- Under a paused partition only. pg-boss fetch, insertion and completion
-- share a transaction. Zero inserted rows must abort the transfer.
WITH transfer AS (
    SELECT $5::jsonb AS policy
), valid AS (
    SELECT policy FROM transfer
    WHERE jsonb_typeof(policy->'single')='boolean'
      AND policy->'CAP_MS' >= policy->'DELAY_MS'
      AND NOT EXISTS (
          SELECT FROM (VALUES
              ('PREPARE_MR',1,5), ('TOKEN',1,30), ('VALIDATE',1,10),
              ('POST',1,5), ('QUERY',1,100), ('AGE',1,604800),
              ('DELAY_MS',50,60000), ('CAP_MS',50,3600000),
              ('LEASE',2,300), ('CONCURRENCY',1,16)
          ) AS limits(key,minimum,maximum)
          WHERE (jsonb_typeof(policy->key)='number'
             AND policy->>key ~ '^[0-9]+$'
             AND policy->key BETWEEN to_jsonb(minimum) AND to_jsonb(maximum)) IS NOT TRUE
      )
), pending AS (
    SELECT s.*, (s.status='QUEUED' AND s.attempt_count=0 AND s.reconciliation_attempt_count=0
        AND s.first_submitted_at IS NULL AND s.last_attempt_at IS NULL
        AND s.provider_location IS NULL AND s.provider_reference IS NULL
        AND s.last_http_status IS NULL AND s.last_provider_status IS NULL
        AND s.last_provider_metadata IS NULL AND s.response_storage_key IS NULL
        AND s.response_received_at IS NULL AND s.response_sha256 IS NULL) AS fresh,
        s.status IN ('ACKNOWLEDGED','PROCESSING') AS acknowledged
    FROM fiscal_submissions s
    WHERE s.id=$2 AND s.status IN ('QUEUED','SUBMITTING','ACKNOWLEDGED','PROCESSING','POST_OUTCOME_UNKNOWN','TECHNICAL_RETRY_PENDING')
        AND s.environment='SANDBOX' AND s.document_type IN ('INVOICE','CREDIT_NOTE')
    FOR UPDATE
)
INSERT INTO fiscal_jobs(id,legacy_job,submission_id,actor_id,correlation_id,phase,policy,
    created_at,run_at,continuation,uncertain,post_count,query_count,import_posts,import_queries,location,acknowledged)
SELECT gen_random_uuid(),$1,s.id,k.id,d.id,'TOKEN',v.policy,
    s.created_at AT TIME ZONE 'UTC',greatest(s.next_attempt_at AT TIME ZONE 'UTC',$4::timestamptz,now()),
    CASE WHEN s.fresh THEN 'VALIDATE' ELSE 'QUERY' END, NOT s.fresh AND NOT s.acknowledged,
    s.attempt_count,s.reconciliation_attempt_count,s.attempt_count,s.reconciliation_attempt_count,
    s.provider_location,s.acknowledged
FROM pending s CROSS JOIN valid v
JOIN fiscal_documents d ON d.id=s.fiscal_document_id AND d.status='READY_TO_SUBMIT' AND d.type=s.document_type
    AND d.tenant_id=s.tenant_id AND d.company_id=s.company_id AND d.environment=s.environment AND d.clave=s.clave
JOIN api_keys k ON k.id=$3 AND k.tenant_id=s.tenant_id AND k.status='ACTIVE' AND k.environment='TEST'
JOIN api_key_companies a ON a.api_key_id=k.id AND a.company_id=s.company_id
WHERE $1::uuid IS NOT NULL AND $4::timestamptz IS NOT NULL
ON CONFLICT (legacy_job) DO NOTHING;
