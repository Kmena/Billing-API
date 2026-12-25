SELECT jsonb_build_object(
  'documentId',fiscal_document_id,'submissionId',id,'clave',clave,'environment',environment,
  'status',status,'attemptCount',attempt_count,'reconciliationAttemptCount',reconciliation_attempt_count,
  'nextAttemptAt',to_char(next_attempt_at,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
  'acceptedAt',to_char(accepted_at,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
  'rejectedAt',to_char(rejected_at,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
  'lastNormalizedErrorCode',last_normalized_error_code,'lastSanitizedErrorMessage',last_sanitized_error_message,
  'lastProviderStatus',last_provider_status,'responseSha256',response_sha256,'responseContentType',response_content_type,
  'responseReceivedAt',to_char(response_received_at,'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
FROM fiscal_submissions WHERE id=$1
