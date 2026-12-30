-- Same issuer, route, order and limits as claim. This read can only schedule
-- a new claim. A full pool can become available via release (notification)
-- or expiry (timer). Age review bypasses capacity but never a live lease.
SELECT ceil(1000 * extract(epoch FROM (min(
    greatest(j.lease_until, least(gate.review_at,
        greatest(j.run_at, CASE WHEN NOT gate.has_slot THEN slots.first_release END)))
) - statement_timestamp())))::bigint AS wake_ms
