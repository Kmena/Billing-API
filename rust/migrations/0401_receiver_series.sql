-- FiscalDocumentType is pinned by the STAG Prisma client. Receiver messages
-- have their own number space, and never add a value to that enum.
CREATE TABLE receiver_sequences (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL REFERENCES tenants,
    company_id uuid NOT NULL REFERENCES companies,
    environment "HaciendaEnvironment" NOT NULL,
    branch_code char(3) NOT NULL,
    terminal_code char(5) NOT NULL,
    document_type text NOT NULL CHECK (document_type IN
        ('RECEIVER_ACCEPT','RECEIVER_PARTIAL','RECEIVER_REJECT')),
    next_value bigint NOT NULL DEFAULT 1,
    last_assigned bigint,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id,company_id,environment,branch_code,terminal_code,document_type)
);

-- Provision newly enabled sandbox points on subsequent runs too. Existing
-- counters are never rewritten, even when a point has been disabled.
CREATE FUNCTION provision_receiver_sequences() RETURNS void LANGUAGE sql AS $$
    INSERT INTO receiver_sequences (id,tenant_id,company_id,environment,branch_code,terminal_code,document_type)
    SELECT gen_random_uuid(),p.tenant_id,p.company_id,p.environment,p.branch_code,p.terminal_code,kind
    FROM fiscal_issuance_points p
    JOIN companies c ON c.id=p.company_id AND c.tenant_id=p.tenant_id
    CROSS JOIN (VALUES ('RECEIVER_ACCEPT'),('RECEIVER_PARTIAL'),('RECEIVER_REJECT')) t(kind)
    WHERE p.active AND p.environment='SANDBOX'
    ON CONFLICT (tenant_id,company_id,environment,branch_code,terminal_code,document_type) DO NOTHING;
$$;
SELECT provision_receiver_sequences();
