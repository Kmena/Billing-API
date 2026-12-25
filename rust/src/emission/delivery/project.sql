UPDATE fiscal_submissions s SET
 status=(CASE WHEN j.result='REVIEW' THEN 'MANUAL_REVIEW_REQUIRED'
   WHEN j.result IS NOT NULL THEN j.result
   WHEN j.last_code='PROCESSING' THEN 'PROCESSING'
   WHEN j.uncertain THEN 'POST_OUTCOME_UNKNOWN'
   WHEN j.acknowledged THEN 'ACKNOWLEDGED'
   WHEN j.last_code LIKE 'ERROR_%' THEN 'TECHNICAL_RETRY_PENDING'
   ELSE 'QUEUED' END)::"FiscalSubmissionStatus",
 version=s.version+1,updated_at=timezone('UTC',clock_timestamp()),
 next_attempt_at=CASE WHEN j.result IS NULL OR (j.result='REVIEW' AND j.run_at>clock_timestamp())
                      THEN timezone('UTC',j.run_at) END,
 reconciliation_attempt_count=j.query_count,attempt_count=j.post_count,
 first_submitted_at=coalesce(s.first_submitted_at,timezone('UTC',sent.started_at)),
 last_attempt_at=coalesce(timezone('UTC',sent.started_at),s.last_attempt_at),
 last_normalized_error_code=CASE WHEN j.last_code LIKE 'ERROR_%' THEN j.last_code END,
 last_sanitized_error_message=NULL,last_http_status=coalesce($2,s.last_http_status),
 provider_location=j.location,
 last_provider_status=CASE WHEN j.last_code IN ('ACCEPTED','REJECTED','PROCESSING','ACKNOWLEDGED') THEN j.last_code ELSE s.last_provider_status END,
 accepted_at=CASE WHEN j.result='ACCEPTED' THEN timezone('UTC',clock_timestamp()) END,
 rejected_at=CASE WHEN j.result='REJECTED' THEN timezone('UTC',clock_timestamp()) END,
 response_storage_key=coalesce(a.storage_key,s.response_storage_key),response_sha256=coalesce(a.sha256,s.response_sha256),
 response_content_type=coalesce(a.content_type,s.response_content_type),response_received_at=coalesce(a.created_at,s.response_received_at)
FROM fiscal_jobs j JOIN fiscal_submissions t ON t.id=j.submission_id
 LEFT JOIN fiscal_attempts sent ON $3 AND sent.job_id=j.id AND sent.lease_version=j.lease_version AND sent.phase='POST'
 LEFT JOIN fiscal_artifacts a ON a.fiscal_document_id=t.fiscal_document_id AND a.company_id=t.company_id AND a.tenant_id=t.tenant_id
 AND a.type='HACIENDA_RESPONSE_XML' AND a.superseded_at IS NULL
WHERE j.id=$1 AND s.id=j.submission_id
