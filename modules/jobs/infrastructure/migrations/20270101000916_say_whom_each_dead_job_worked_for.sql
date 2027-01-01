-- As in jobs.jobs, for dead jobs: the tenant, or null for the deployment
-- itself (ADR 0220).
SET LOCAL lock_timeout = '5s';

ALTER TABLE jobs.dead_jobs ADD COLUMN tenant_id UUID;

CREATE OR REPLACE FUNCTION jobs.drop_the_dead_value_before() RETURNS trigger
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
    IF (NEW.error IS DISTINCT FROM OLD.error
        OR (NEW.error IS NOT NULL AND a_tie_changes))
       AND NEW.encrypted_error IS NOT DISTINCT FROM OLD.encrypted_error THEN
        dropped := dropped OR NEW.encrypted_error IS NOT NULL;
        NEW.encrypted_error := NULL;
    END IF;
    IF dropped AND num_nonnulls(NEW.encrypted_payload, NEW.encrypted_error) = 0 THEN
        NEW.key_version := NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE TRIGGER dead_jobs_drop_the_value_before
    BEFORE UPDATE OF payload, error, kind, tenant_id ON jobs.dead_jobs
    FOR EACH ROW
    WHEN (OLD.payload IS DISTINCT FROM NEW.payload
          OR OLD.error IS DISTINCT FROM NEW.error
          OR OLD.kind IS DISTINCT FROM NEW.kind
          OR OLD.tenant_id IS DISTINCT FROM NEW.tenant_id)
    EXECUTE FUNCTION jobs.drop_the_dead_value_before();
