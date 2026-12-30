-- LAB v2 is opt-in. No legacy key, order, document or binding is migrated.
CREATE TABLE fiscal_association_grants (
    association_id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    company_id uuid NOT NULL,
    environment "HaciendaEnvironment" NOT NULL DEFAULT 'SANDBOX' CHECK (environment='SANDBOX'),
    point_ids uuid[] NOT NULL CHECK (cardinality(point_ids)>0 AND array_position(point_ids,NULL) IS NULL),
    operations text[] NOT NULL CHECK (cardinality(operations)>0 AND array_position(operations,NULL) IS NULL
        AND operations <@ ARRAY['emit','read_own','read_other','correct','download','transport','admin']),
    valid_from timestamptz NOT NULL DEFAULT '-infinity',
    valid_until timestamptz NOT NULL DEFAULT 'infinity',
    version bigint NOT NULL DEFAULT 1 CHECK (version>0),
    active boolean NOT NULL DEFAULT false,
    write_domain varchar(128),
    FOREIGN KEY(association_id,tenant_id,environment) REFERENCES fiscal_consumer_associations(id,tenant_id,environment),
    FOREIGN KEY(company_id,tenant_id) REFERENCES companies(id,tenant_id),
    CHECK (valid_until>valid_from),
    CHECK (NOT (operations && ARRAY['emit','correct','transport']) OR
        (write_domain IS NOT NULL AND write_domain ~ '^[a-z0-9][a-z0-9._-]{0,127}$'))
);
CREATE UNIQUE INDEX fiscal_domain_owner ON fiscal_association_grants
    (tenant_id,company_id,environment,write_domain)
    WHERE active AND operations && ARRAY['emit','correct','transport'];

CREATE FUNCTION billing_grant_version() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='UPDATE' THEN
        IF (NEW.association_id,NEW.company_id,NEW.tenant_id,NEW.environment,NEW.write_domain)
          IS DISTINCT FROM (OLD.association_id,OLD.company_id,OLD.tenant_id,OLD.environment,OLD.write_domain)
        THEN RAISE EXCEPTION 'immutable grant identity'; END IF;
        NEW.version := OLD.version+1;
    END IF;
    IF NOT EXISTS (SELECT FROM fiscal_consumer_associations a
        JOIN fiscal_consumer_companies m ON m.id=a.consumer_company_id AND m.tenant_id=a.tenant_id
        WHERE a.id=NEW.association_id AND a.tenant_id=NEW.tenant_id AND a.environment=NEW.environment
          AND m.company_id=NEW.company_id)
      OR EXISTS (SELECT FROM unnest(NEW.point_ids) requested(id)
          WHERE NOT EXISTS (SELECT FROM fiscal_issuance_points p WHERE p.id=requested.id AND
            p.company_id=NEW.company_id AND p.tenant_id=NEW.tenant_id AND p.environment=NEW.environment))
    THEN RAISE EXCEPTION 'grant scope mismatch'; END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER fiscal_grant_version BEFORE INSERT OR UPDATE ON fiscal_association_grants
    FOR EACH ROW EXECUTE FUNCTION billing_grant_version();

-- Preserve the complete legacy command boundary. API also checks UTF-8 bytes.
ALTER TABLE fiscal_idempotency_keys_v2 ALTER COLUMN key TYPE varchar(255);

-- A TLS order retains the exact caller key. Keep the old unique namespace
-- for all earlier orders and permit independent v2 commands per association.
ALTER TABLE fiscal_tls_orders ADD COLUMN association_id uuid REFERENCES fiscal_consumer_associations(id),
    ADD CONSTRAINT tls_association_lab CHECK (association_id IS NULL OR (route='SIMULATOR_TLS' AND document_id IS NOT NULL));
CREATE UNIQUE INDEX tls_v1_command ON fiscal_tls_orders(tenant_id,company_id,idempotency_key)
    WHERE association_id IS NULL;
CREATE UNIQUE INDEX tls_v2_command ON fiscal_tls_orders(tenant_id,company_id,association_id,idempotency_key)
    WHERE association_id IS NOT NULL;
ALTER TABLE fiscal_tls_orders DROP CONSTRAINT fiscal_tls_orders_tenant_id_company_id_idempotency_key_key;


-- No caller can choose its TLS namespace. In particular an MR/legacy order
-- cannot masquerade as an application command. An association never changes
-- the key, request digest or identity of an existing fiscal command.
CREATE FUNCTION billing_tls_identity() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.document_id IS NOT NULL AND NOT EXISTS (
        SELECT FROM fiscal_documents d WHERE d.id=NEW.document_id AND d.tenant_id=NEW.tenant_id
          AND d.company_id=NEW.company_id AND d.environment='SANDBOX' AND d.clave=NEW.clave
          AND d.idempotency_key=NEW.idempotency_key
          AND d.origin_association_id IS NOT DISTINCT FROM NEW.association_id
          AND (NEW.association_id IS NULL OR EXISTS (
              SELECT FROM fiscal_idempotency_keys_v2 k WHERE k.association_id=NEW.association_id
                AND k.tenant_id=d.tenant_id AND k.environment=d.environment AND k.fiscal_document_id=d.id
                AND k.key=d.idempotency_key AND k.request_hash=d.request_hash AND k.state='COMMITTED'
                AND k.operation='CREATE_'||d.type::text)))
    THEN RAISE EXCEPTION 'invalid order binding'; END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER tls_identity BEFORE INSERT OR UPDATE OF document_id,tenant_id,company_id,route,
    clave,idempotency_key,association_id,receiver_message_id ON fiscal_tls_orders
    FOR EACH ROW EXECUTE FUNCTION billing_tls_identity();

-- Only vetted synthetic associations can produce this row. The application
-- still intersects scopes, document, point, purpose and submitted key hash.
CREATE VIEW billing_lab_grants AS
SELECT k.id actor, k.tenant_id, m.company_id, a.environment, c.id consumer_id, a.id association_id,
    g.point_ids,g.operations,g.version,
    jsonb_build_array(b.xmin::text,a.xmin::text,m.xmin::text,c.xmin::text,g.xmin::text,g.version) revisions
FROM api_keys k
JOIN api_key_companies ac ON ac.api_key_id=k.id
JOIN fiscal_consumer_key_bindings b ON b.api_key_id=k.id AND b.tenant_id=k.tenant_id
JOIN fiscal_consumer_associations a ON a.id=b.association_id AND a.tenant_id=k.tenant_id
JOIN fiscal_consumer_companies m ON m.id=a.consumer_company_id AND m.tenant_id=k.tenant_id
    AND m.company_id=ac.company_id
JOIN fiscal_consumers c ON c.id=m.consumer_id AND c.tenant_id=k.tenant_id
JOIN fiscal_association_grants g ON g.association_id=a.id AND g.tenant_id=a.tenant_id
    AND g.company_id=m.company_id AND g.environment=a.environment
WHERE k.integration_profile='billing-consumer-v2' AND k.environment='TEST' AND a.environment='SANDBOX'
    AND k.status='ACTIVE' AND k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at>clock_timestamp())
    AND a.status='ACTIVE' AND m.status='ACTIVE' AND c.status='ACTIVE' AND g.active
    AND g.valid_from<=clock_timestamp() AND g.valid_until>clock_timestamp();
