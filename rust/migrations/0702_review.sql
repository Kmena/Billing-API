-- Manual authorization is bounded independently of the frozen admission
-- policy. Original creation, attempt history and imported counts never reset.
ALTER TABLE fiscal_jobs
    ADD COLUMN review_until timestamptz,
    ADD COLUMN review_limits jsonb NOT NULL DEFAULT '{}'::jsonb
        CHECK (jsonb_typeof(review_limits)='object');
