-- The API already holds the cursor lock. Never infer a safe initial POST
-- from a zero counter alone. Require a coherent pre-send state, complete
-- history, and positive evidence for every earlier POST reservation.
WITH candidate AS (
    SELECT j.*, w.document_id, w.company_id, w.tenant_id,
        j.post_count=0 AND j.query_count=0 AND j.import_posts=0 AND j.import_queries=0
        AND NOT j.uncertain AND NOT j.acknowledged AND j.location IS NULL
        AND j.phase IN ('PREPARE_MR','TOKEN','VALIDATE','POST')
        AND j.continuation IN ('VALIDATE','POST')
        AND ((m.id IS NOT NULL AND m.hacienda_status='UNKNOWN' AND m.delivery_status='MANUAL_REVIEW'
              AND NOT EXISTS (SELECT FROM receiver_artifacts x WHERE x.message_id=m.id AND x.kind='HACIENDA_RESPONSE_XML'))
            OR (s.id IS NOT NULL AND s.status='MANUAL_REVIEW_REQUIRED' AND s.attempt_count=0
              AND s.reconciliation_attempt_count=0 AND s.first_submitted_at IS NULL AND s.last_attempt_at IS NULL
              AND s.provider_location IS NULL AND s.provider_reference IS NULL AND s.last_provider_status IS NULL
              AND s.last_provider_metadata IS NULL
              AND (s.last_http_status IS NULL OR EXISTS (SELECT FROM fiscal_attempts prior
                 WHERE prior.job_id=j.id AND prior.phase IN ('TOKEN','VALIDATE') AND prior.http_status=s.last_http_status))
              AND s.response_storage_key IS NULL AND s.response_sha256 IS NULL AND s.response_received_at IS NULL))
        AND j.lease_version=(SELECT count(*) FROM fiscal_attempts a WHERE a.job_id=j.id)
        AND NOT EXISTS (
            SELECT FROM fiscal_attempts a WHERE a.job_id=j.id AND (
                a.finished_at IS NULL OR a.result IS NULL OR a.attempt<>a.lease_version
                OR a.lease_version NOT BETWEEN 1 AND j.lease_version
                OR a.phase NOT IN ('PREPARE_MR','TOKEN','VALIDATE','POST')
                OR (a.phase='POST' AND (a.http_status IS NOT NULL
                    OR a.result NOT IN ('ERROR_CONNECT','ERROR_TOKEN_MISSING','ERROR_LOCAL_CHECK')))
            )
        ) AS unsent,
        EXISTS (SELECT FROM fiscal_attempts a WHERE a.job_id=j.id AND a.phase='VALIDATE'
                AND a.result='VALIDATED' AND a.http_status=200) AS validated
    FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id
    LEFT JOIN fiscal_submissions s ON s.id=j.submission_id
    LEFT JOIN receiver_messages m ON m.id=j.receiver_message_id
    WHERE j.id=$1 AND j.result='REVIEW' AND j.owner_id IS NULL AND j.policy IS NOT NULL
), plan AS (
    SELECT c.*,
        CASE WHEN unsent AND phase='PREPARE_MR' AND receiver_message_id IS NOT NULL
             THEN 'PREPARE_MR' ELSE 'TOKEN' END AS first_phase,
        CASE WHEN unsent IS NOT TRUE THEN 'QUERY'
             WHEN phase='POST' OR continuation='POST' THEN CASE WHEN validated THEN 'POST' ELSE 'QUERY' END
             ELSE 'VALIDATE' END AS resume_phase,
        greatest(run_at,clock_timestamp()) AS earliest
    FROM candidate c
), granted AS (
    UPDATE fiscal_jobs j SET actor_id=$2, phase=p.first_phase,continuation=p.resume_phase,
        result=NULL, resolved_at=NULL, review_grants=p.review_grants+1, run_at=p.earliest,
        review_until=p.earliest+make_interval(secs=>greatest((p.policy->>'AGE')::int,2*(p.policy->>'LEASE')::int)),
        review_limits=(
            SELECT coalesce(jsonb_object_agg(b.phase,b.used+1),'{}'::jsonb) FROM (
                SELECT v.phase,(SELECT count(*) FROM fiscal_attempts a WHERE a.job_id=p.id AND a.phase=v.phase)
                    + CASE v.phase WHEN 'QUERY' THEN p.import_queries WHEN 'POST' THEN p.import_posts ELSE 0 END AS used
                FROM (VALUES ('TOKEN'),('PREPARE_MR'),('VALIDATE'),('POST'),('QUERY')) v(phase)
                WHERE v.phase IN ('TOKEN',p.first_phase,p.resume_phase)
            ) b WHERE b.used >= (p.policy->>b.phase)::int
        )
    FROM plan p WHERE j.id=p.id AND j.result='REVIEW'
    RETURNING j.*,p.tenant_id,p.company_id,p.document_id
)
INSERT INTO audit_logs(id,tenant_id,company_id,api_key_id,actor,action,resource,event_class,metadata,correlation_id)
SELECT gen_random_uuid(),tenant_id,company_id,actor_id,'api-key:'||actor_id::text,
    'submission.review-authorized',id::text,'FISCAL_AUDIT',jsonb_build_object(
        'operation',document_id,'reason',$3::text,'grant',review_grants,'phase',phase,
        'continuation',continuation,'limits',review_limits,'until',review_until),correlation_id::text
FROM granted;
