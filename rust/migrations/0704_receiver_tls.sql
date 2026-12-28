-- A supplier invoice is not one of our fiscal_documents. Link a receiver
-- order to the actual message + sequence. Preserve the sale invariants.
ALTER TABLE fiscal_tls_orders
    ADD COLUMN receiver_message_id uuid UNIQUE REFERENCES receiver_messages(id),
    ADD COLUMN receiver_sequence text,
    ALTER COLUMN document_id DROP NOT NULL,
    ALTER COLUMN signed_sha256 DROP NOT NULL,
    ADD CONSTRAINT tls_order_identity CHECK (
      (document_id IS NOT NULL AND signed_sha256 IS NOT NULL
        AND receiver_message_id IS NULL AND receiver_sequence IS NULL)
      OR (document_id IS NULL AND route='SIMULATOR_TLS'
        AND receiver_message_id IS NOT NULL AND receiver_sequence IS NOT NULL
        AND receiver_sequence ~ '^[0-9]{8}0[567][0-9]{10}$'
        AND idempotency_key LIKE 'sim-mr-%'
        AND (signed_sha256 IS NOT NULL OR (validated_at IS NULL AND post_reserved_at IS NULL
          AND acknowledged_at IS NULL AND verified_at IS NULL)))
    );
CREATE VIEW receiver_tls_timing AS
SELECT o.*, m.decision, m.delivery_status, m.hacienda_status,
       a.created_at AS signed_at, m.created_at AS requested_at
FROM fiscal_tls_orders o
JOIN receiver_messages m ON m.id=o.receiver_message_id AND m.tenant_id=o.tenant_id
 AND m.company_id=o.company_id AND m.invoice_key=o.clave AND m.receiver_sequence=o.receiver_sequence
LEFT JOIN receiver_artifacts a ON a.message_id=m.id AND a.kind='SIGNED_XML' AND a.sha256=o.signed_sha256;
