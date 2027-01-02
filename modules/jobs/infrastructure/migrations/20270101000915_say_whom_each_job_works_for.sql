-- The tenant that a job works for, or null for the deployment itself
-- (ADR 0220). Workers serve everybody, so nothing hides a row by it. What the
-- job carries is tied to it, as to its kind, where there is one.
SET LOCAL lock_timeout = '5s';

ALTER TABLE jobs.jobs ADD COLUMN tenant_id UUID;

-- As before, and where the job's tenant changes too, beside which alone what
-- is encrypted opens.
CREATE OR REPLACE FUNCTION jobs.drop_the_value_before() RETURNS trigger
    LANGUAGE plpgsql
AS $$
DECLARE
    dropped BOOLEAN := false;
    a_tie_changes BOOLEAN := NEW.kind IS DISTINCT FROM OLD.kind
        OR NEW.tenant_id IS DISTINCT FROM OLD.tenant_id;
BEGIN
    IF (NEW.payload IS DISTINCT FROM OLD.payload
        OR (NEW.payload IS NOT NULL AND a_tie_changes))
       AND NEW.encrypted_payload IS NOT DISTINCT FROM OLD.encrypted_payload THEN
        dropped := dropped OR NEW.encrypted_payload IS NOT NULL;
        NEW.encrypted_payload := NULL;
    END IF;
    IF (NEW.last_error IS DISTINCT FROM OLD.last_error
        OR (NEW.last_error IS NOT NULL AND a_tie_changes))
       AND NEW.encrypted_last_error IS NOT DISTINCT FROM OLD.encrypted_last_error THEN
        dropped := dropped OR NEW.encrypted_last_error IS NOT NULL;
        NEW.encrypted_last_error := NULL;
    END IF;
    -- With nothing encrypted left, the row is as one from before.
    IF dropped AND num_nonnulls(NEW.encrypted_payload, NEW.encrypted_last_error) = 0 THEN
        NEW.key_version := NULL;
    END IF;
    RETURN NEW;
END;
$$;

-- Not for a claim or a lease, which change none of them.
CREATE OR REPLACE TRIGGER jobs_drop_the_value_before
    BEFORE UPDATE OF payload, last_error, kind, tenant_id ON jobs.jobs
    FOR EACH ROW
    WHEN (OLD.payload IS DISTINCT FROM NEW.payload
          OR OLD.last_error IS DISTINCT FROM NEW.last_error
          OR OLD.kind IS DISTINCT FROM NEW.kind
          OR OLD.tenant_id IS DISTINCT FROM NEW.tenant_id)
    EXECUTE FUNCTION jobs.drop_the_value_before();
