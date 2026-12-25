-- The external invoice key never competes with a seller's FE or submission.
CREATE TABLE receiver_messages (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL REFERENCES tenants,
    company_id uuid NOT NULL REFERENCES companies,
    environment "HaciendaEnvironment" NOT NULL,
    api_key_id uuid NOT NULL REFERENCES api_keys,
    issuance_point_id uuid NOT NULL REFERENCES fiscal_issuance_points,
    invoice_key char(50) NOT NULL CHECK (invoice_key ~ '^506[0-9]{26}01[0-9]{19}$'),
    receiver_sequence char(20) NOT NULL CHECK (receiver_sequence ~ '^[0-9]{8}0[567][0-9]{10}$'),
    decision text NOT NULL,
    authorization_id text NOT NULL CHECK (btrim(authorization_id) <> ''),
    reason text CHECK (length(btrim(reason)) BETWEEN 5 AND 160),
    order_body jsonb NOT NULL,
    total numeric(18,5) NOT NULL CHECK (total >= 0),
    tax numeric(18,5) NOT NULL CHECK (tax >= 0),
    request_hash char(64) NOT NULL,
    delivery_status text NOT NULL DEFAULT 'QUEUED',
    hacienda_status text NOT NULL DEFAULT 'UNKNOWN',
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (decision = 'ACCEPT' OR reason IS NOT NULL),
    CHECK ((decision,substr(receiver_sequence,9,2)) IN
        (('ACCEPT','05'),('PARTIAL','06'),('REJECT','07'))),
    UNIQUE (tenant_id,company_id,environment,receiver_sequence),
    UNIQUE (tenant_id,company_id,environment,id)
);
CREATE UNIQUE INDEX receiver_pending_invoice
    ON receiver_messages(tenant_id,company_id,environment,invoice_key)
    WHERE delivery_status <> 'FINISHED';

-- A double click can use two transport keys for one decision.
CREATE TABLE receiver_message_keys (
    tenant_id uuid NOT NULL,
    company_id uuid NOT NULL,
    environment "HaciendaEnvironment" NOT NULL,
    key uuid NOT NULL,
    operation_id uuid NOT NULL,
    PRIMARY KEY (tenant_id,company_id,environment,key),
    FOREIGN KEY (tenant_id,company_id,environment,operation_id)
        REFERENCES receiver_messages(tenant_id,company_id,environment,id)
);

-- Durable intent only. No worker runs in this stage.
CREATE TABLE fiscal_jobs (
    id uuid PRIMARY KEY,
    receiver_message_id uuid REFERENCES receiver_messages,
    submission_id uuid REFERENCES fiscal_submissions,
    phase text NOT NULL,
    correlation_id uuid NOT NULL,
    owner_id uuid,
    lease_version bigint NOT NULL DEFAULT 0,
    lease_until timestamptz,
    run_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    result text,
    CHECK (num_nonnulls(receiver_message_id,submission_id) = 1),
    CHECK ((owner_id IS NULL) = (lease_until IS NULL)),
    UNIQUE (receiver_message_id,phase),
    UNIQUE (submission_id,phase)
);
CREATE INDEX fiscal_jobs_due ON fiscal_jobs(run_at) WHERE result IS NULL;
CREATE TABLE fiscal_attempts (
    job_id uuid NOT NULL REFERENCES fiscal_jobs,
    attempt integer NOT NULL CHECK (attempt > 0),
    owner_id uuid NOT NULL,
    lease_version bigint NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    result text,
    PRIMARY KEY (job_id,attempt)
);
