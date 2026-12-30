-- As in jobs.jobs, for dead jobs: `payload` and `error` are encrypted, and
-- null, unless APP_ENCRYPTION is `both` or `off` (ADR 0184).
SET LOCAL lock_timeout = '5s';

ALTER TABLE jobs.dead_jobs
    ADD COLUMN encrypted_payload BYTEA,
    ADD COLUMN encrypted_error BYTEA,
    ADD COLUMN key_version INTEGER,
    ALTER COLUMN payload DROP NOT NULL,
    ALTER COLUMN error DROP NOT NULL;

-- As jobs.drop_the_value_before(): a worker of a release from before writes
-- over the row of a job that died before, and knows only what is readable.
CREATE FUNCTION jobs.drop_the_dead_value_before() RETURNS trigger
    LANGUAGE plpgsql
AS $$
DECLARE
    dropped BOOLEAN := false;
BEGIN
    IF (NEW.payload IS DISTINCT FROM OLD.payload
        OR (NEW.payload IS NOT NULL AND NEW.kind IS DISTINCT FROM OLD.kind))
       AND NEW.encrypted_payload IS NOT DISTINCT FROM OLD.encrypted_payload THEN
        dropped := dropped OR NEW.encrypted_payload IS NOT NULL;
        NEW.encrypted_payload := NULL;
    END IF;
    IF (NEW.error IS DISTINCT FROM OLD.error
        OR (NEW.error IS NOT NULL AND NEW.kind IS DISTINCT FROM OLD.kind))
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

CREATE TRIGGER dead_jobs_drop_the_value_before
    BEFORE UPDATE OF payload, error, kind ON jobs.dead_jobs
    FOR EACH ROW
    WHEN (OLD.payload IS DISTINCT FROM NEW.payload
          OR OLD.error IS DISTINCT FROM NEW.error
          OR OLD.kind IS DISTINCT FROM NEW.kind)
    EXECUTE FUNCTION jobs.drop_the_dead_value_before();
