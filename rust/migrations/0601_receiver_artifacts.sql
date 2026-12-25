-- MR is identified by buyer, original key and its own receiver sequence.
-- Never use an issuer document or submission as the parent of MR evidence.
CREATE TABLE receiver_artifacts (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    company_id uuid NOT NULL,
    environment "HaciendaEnvironment" NOT NULL,
    message_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('SIGNED_XML','HACIENDA_RESPONSE_XML')),
    storage_key text NOT NULL UNIQUE,
    sha256 char(64) NOT NULL,
    size_bytes integer NOT NULL CHECK (size_bytes > 0),
    signing_certificate_id uuid REFERENCES fiscal_signing_certificates,
    unsigned_xml_storage_key text,
    unsigned_xml_sha256 char(64),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (tenant_id,company_id,environment,message_id)
        REFERENCES receiver_messages(tenant_id,company_id,environment,id),
    UNIQUE(message_id,kind),
    CHECK ((kind='SIGNED_XML' AND num_nonnulls(signing_certificate_id,unsigned_xml_storage_key,unsigned_xml_sha256)=3)
        OR (kind='HACIENDA_RESPONSE_XML' AND num_nonnulls(signing_certificate_id,unsigned_xml_storage_key,unsigned_xml_sha256)=0))
);
