-- A hint only. PostgreSQL delivers it after commit, discards it on rollback
-- and folds identical channel/payload pairs in a single transaction.
CREATE FUNCTION billing_notify_work_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    PERFORM pg_catalog.pg_notify('billing_work_changed', '');
    RETURN NULL;
END;
$$;

-- Include releases, rescheduling, review and expiry extensions. A statement
-- that actually changed zero rows must never wake a sleeping consumer.
CREATE TRIGGER billing_work_changed
AFTER INSERT OR UPDATE OR DELETE ON fiscal_jobs
FOR EACH ROW EXECUTE FUNCTION billing_notify_work_change();
