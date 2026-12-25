-- One mutable cursor per intent. Each lease leaves immutable phase history.
ALTER TABLE fiscal_jobs
    ADD COLUMN actor_id uuid REFERENCES api_keys,
    ADD COLUMN created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    ADD COLUMN resolved_at timestamptz,
    ADD COLUMN policy jsonb,
    ADD COLUMN continuation text NOT NULL DEFAULT 'VALIDATE',
    ADD COLUMN last_code text,
    ADD COLUMN acknowledged boolean NOT NULL DEFAULT false,
    ADD COLUMN uncertain boolean NOT NULL DEFAULT false,
    ADD COLUMN token_version bigint NOT NULL DEFAULT 0,
    ADD COLUMN import_posts integer NOT NULL DEFAULT 0,
    ADD COLUMN import_queries integer NOT NULL DEFAULT 0,
    ADD COLUMN post_count integer NOT NULL DEFAULT 0 CHECK(post_count>=0),
    ADD COLUMN query_count integer NOT NULL DEFAULT 0 CHECK(query_count>=0),
    ADD COLUMN review_grants integer NOT NULL DEFAULT 0,
    ADD COLUMN location text,
    ADD COLUMN legacy_job uuid UNIQUE,
    ADD UNIQUE (receiver_message_id),
    ADD UNIQUE (submission_id);
UPDATE fiscal_jobs j SET actor_id=m.api_key_id,created_at=m.created_at
FROM receiver_messages m WHERE j.receiver_message_id=m.id;
ALTER TABLE fiscal_jobs ALTER COLUMN actor_id SET NOT NULL;
ALTER TABLE fiscal_attempts ADD COLUMN phase text NOT NULL,
    ADD COLUMN phase_attempt integer NOT NULL CHECK(phase_attempt>0),
    ADD COLUMN http_status integer,
    ADD COLUMN next_at timestamptz,
    ADD COLUMN next_phase text,
    ADD UNIQUE (job_id,phase,phase_attempt);
CREATE VIEW fiscal_work AS
SELECT j.*, coalesce(m.tenant_id,s.tenant_id) AS tenant_id,
    coalesce(m.company_id,s.company_id) AS company_id,
    coalesce(m.environment,s.environment)::text AS environment,
    coalesce(m.id,d.id) AS document_id,
    coalesce('RECEIVER_'||m.decision,s.document_type::text) AS kind,
    coalesce(m.invoice_key,s.clave)::text AS clave,
    coalesce(m.receiver_sequence,d.consecutive)::text AS sequence,
    coalesce(m.delivery_status,s.status::text) AS status,
    d.status::text AS document_status, s.signed_xml_sha256 AS signed_digest
FROM fiscal_jobs j
LEFT JOIN receiver_messages m ON m.id=j.receiver_message_id
LEFT JOIN fiscal_submissions s ON s.id=j.submission_id
LEFT JOIN fiscal_documents d ON d.id=s.fiscal_document_id AND d.company_id=s.company_id
 AND d.tenant_id=s.tenant_id AND d.environment=s.environment AND d.type=s.document_type
 AND d.clave=s.clave AND d.disposed_at IS NULL;
CREATE VIEW fiscal_queue_metrics AS
SELECT company_id,environment,
    count(*) FILTER(WHERE result IS NULL) AS pending,
    max(clock_timestamp()-created_at) FILTER(WHERE result IS NULL) AS oldest,
    count(*) FILTER(WHERE lease_until<clock_timestamp()) AS expired,
    count(*) FILTER(WHERE result IS NULL AND uncertain) AS unknown,
    count(*) FILTER(WHERE result IS NULL AND (phase='QUERY' OR continuation='QUERY')) AS inquiries,
    count(*) FILTER(WHERE result='REVIEW') AS alerts,
    avg(resolved_at-created_at) FILTER(WHERE result IN ('ACCEPTED','REJECTED')) AS decision_time,
    sum((SELECT count(*) FROM fiscal_attempts a WHERE a.job_id=w.id AND a.result LIKE 'ERROR_%')) AS errors
FROM fiscal_work w GROUP BY company_id,environment;
