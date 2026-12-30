  AND (j.owner_id IS NULL OR j.lease_until<=statement_timestamp())
  -- Age review consumes no network slot and must not wait for one.
  AND (age.too_old OR (j.run_at<=statement_timestamp() AND
      -- Expiry only closes the old attempt. A new attempt needs a free
      -- slot under both the active ceiling (NULL if idle) and its own.
      gate.has_slot))
ORDER BY age.too_old DESC,j.run_at,j.id LIMIT 1 FOR UPDATE OF j SKIP LOCKED
