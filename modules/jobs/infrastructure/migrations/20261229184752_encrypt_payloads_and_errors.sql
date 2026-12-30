-- What a job carries, and why it failed, is encrypted (ADR 0184), tied to the
-- job's kind. The readable columns are then null, unless APP_ENCRYPTION is
-- `both` or `off`: a release from before, which knows of no null there, fails
-- on such a row.
SET LOCAL lock_timeout = '5s';

ALTER TABLE jobs.jobs
    ADD COLUMN encrypted_payload BYTEA,
    ADD COLUMN encrypted_last_error BYTEA,
    -- The version of the module's key that encrypted the row's values, or 0
    -- where they are readable. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    -- As jobs.unique_keys.key_code, for the key that the job holds.
    ADD COLUMN unique_code BYTEA,
    ALTER COLUMN payload DROP NOT NULL;

-- A worker of a release from before writes the readable columns alone, as
-- where a job fails. What is encrypted beside one is then of the value
-- before, and goes, so that the two never say different things. Bento from
-- this release on writes both, and the encrypted one is never twice the same.
-- It goes too where the job's kind changes, beside which alone it opens, and
-- the readable column holds the value as well. Where that holds none, it
-- stays, and the job does not run.
CREATE FUNCTION jobs.drop_the_value_before() RETURNS trigger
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
    IF (NEW.last_error IS DISTINCT FROM OLD.last_error
        OR (NEW.last_error IS NOT NULL AND NEW.kind IS DISTINCT FROM OLD.kind))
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
CREATE TRIGGER jobs_drop_the_value_before
    BEFORE UPDATE OF payload, last_error, kind ON jobs.jobs
    FOR EACH ROW
    WHEN (OLD.payload IS DISTINCT FROM NEW.payload
          OR OLD.last_error IS DISTINCT FROM NEW.last_error
          OR OLD.kind IS DISTINCT FROM NEW.kind)
    EXECUTE FUNCTION jobs.drop_the_value_before();
