-- One serial decision, no reservation, no credentials. $1 is always NULL
-- for this selector; only the issuer-specific claim may consume capacity.
WITH turns AS (
SELECT w.company_id, ceil(1000 * extract(epoch FROM (min(
    greatest(j.lease_until, least(gate.review_at,
        greatest(j.run_at, CASE WHEN NOT gate.has_slot THEN slots.first_release END)))
) - statement_timestamp())))::bigint AS wake_ms
