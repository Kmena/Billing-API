-- Keep every 0704 row valid. Each MR still references one source + buyer sequence.
ALTER TABLE fiscal_tls_orders DROP CONSTRAINT tls_order_identity,
    ADD CONSTRAINT tls_order_identity CHECK (
      (document_id IS NOT NULL AND signed_sha256 IS NOT NULL
        AND receiver_message_id IS NULL AND receiver_sequence IS NULL)
      OR (document_id IS NULL AND receiver_message_id IS NOT NULL AND receiver_sequence IS NOT NULL
        AND receiver_sequence ~ '^[0-9]{8}0[567][0-9]{10}$'
        AND ((route='SIMULATOR_TLS' AND idempotency_key LIKE 'sim-mr-%')
          OR (route='STAG' AND idempotency_key ~ '^rust-mr-[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'))
        AND (signed_sha256 IS NOT NULL OR (validated_at IS NULL AND post_reserved_at IS NULL
          AND acknowledged_at IS NULL AND verified_at IS NULL)))
    );
