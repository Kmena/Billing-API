-- A TLS order is permanently bound to an existing authorized FE. A post
-- reservation and fiscal_attempts are committed before invoking the adapter.
CREATE TABLE fiscal_tls_orders (
    job_id uuid PRIMARY KEY REFERENCES fiscal_jobs(id),
    document_id uuid UNIQUE NOT NULL REFERENCES fiscal_documents(id),
    company_id uuid NOT NULL REFERENCES companies(id),
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    route text NOT NULL CHECK (route IN ('SIMULATOR_TLS','STAG')),
    idempotency_key text NOT NULL,
    clave text NOT NULL CHECK (clave ~ '^[0-9]{50}$'),
    signed_sha256 text NOT NULL CHECK (signed_sha256 ~ '^[0-9a-f]{64}$'),
    admitted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    validated_at timestamptz,
    post_reserved_at timestamptz,
    post_lease bigint,
    acknowledged_at timestamptz,
    verified_at timestamptz,
    response_sha256 text,
    authority_sha256 text,
    warning_53 boolean NOT NULL DEFAULT false,
    UNIQUE (tenant_id,company_id,idempotency_key),
    UNIQUE (company_id,clave),
    CHECK ((post_reserved_at IS NULL)=(post_lease IS NULL)),
    CHECK (post_reserved_at IS NULL OR validated_at IS NOT NULL),
    CHECK (verified_at IS NULL OR (response_sha256 IS NOT NULL AND authority_sha256 IS NOT NULL))
);
ALTER TABLE fiscal_attempts ADD COLUMN provider_body_sha256 text;
CREATE VIEW fiscal_tls_timing AS
SELECT o.*, d.issue_date AT TIME ZONE 'UTC' AS issued_at, x.signed_at AT TIME ZONE 'UTC' AS signed_at,
    extract(epoch FROM x.signed_at - d.issue_date) AS signing_seconds,
    extract(epoch FROM o.post_reserved_at - (x.signed_at AT TIME ZONE 'UTC')) AS dispatch_seconds,
    extract(epoch FROM o.acknowledged_at - o.post_reserved_at) AS acknowledgment_seconds,
    extract(epoch FROM o.verified_at - o.post_reserved_at) AS resolution_seconds
FROM fiscal_tls_orders o
JOIN fiscal_documents d ON d.id=o.document_id AND d.tenant_id=o.tenant_id AND d.company_id=o.company_id
JOIN fiscal_xml_artifacts x ON x.fiscal_document_id=d.id AND x.signed_xml_sha256=o.signed_sha256;
