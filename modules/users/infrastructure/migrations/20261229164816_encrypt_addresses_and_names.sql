-- A person's address and name are encrypted (ADR 0184). `email` and `name`
-- are then null, unless APP_ENCRYPTION is `both` or `off`: a release from
-- before, which knows of no null there, fails on such a row, and does not
-- take an empty text for someone's address.
SET LOCAL lock_timeout = '5s';
ALTER TABLE users.users
    ADD COLUMN encrypted_email BYTEA,
    ADD COLUMN encrypted_name BYTEA,
    -- A code of the address that only the module's key makes. People are
    -- found by it, and it keeps an address to one account.
    ADD COLUMN email_fingerprint BYTEA,
    -- The version of the module's key that encrypted the row's values, or 0
    -- where they are readable. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ALTER COLUMN email DROP NOT NULL,
    ALTER COLUMN name DROP NOT NULL;

-- A release from before this writes the readable columns alone. What is
-- encrypted beside one is then of the value before, which would count again
-- once only encrypted ones do. So it goes, and its fingerprint with it. What
-- this release writes is encrypted anew each time, so it stays.
CREATE FUNCTION users.drop_the_value_before() RETURNS trigger
    LANGUAGE plpgsql
AS $$
DECLARE
    dropped BOOLEAN := FALSE;
BEGIN
    IF NEW.email IS DISTINCT FROM OLD.email
       AND NEW.encrypted_email = OLD.encrypted_email THEN
        NEW.encrypted_email := NULL;
        NEW.email_fingerprint := NULL;
        dropped := TRUE;
    END IF;
    IF NEW.name IS DISTINCT FROM OLD.name
       AND NEW.encrypted_name = OLD.encrypted_name THEN
        NEW.encrypted_name := NULL;
        dropped := TRUE;
    END IF;
    -- Once nothing here is encrypted any more, the row is as one from before.
    IF dropped AND num_nonnulls(NEW.encrypted_email, NEW.encrypted_name) = 0 THEN
        NEW.key_version := NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER users_drop_the_value_before
    BEFORE UPDATE OF email, name ON users.users
    FOR EACH ROW
    WHEN (OLD.email IS DISTINCT FROM NEW.email OR OLD.name IS DISTINCT FROM NEW.name)
    EXECUTE FUNCTION users.drop_the_value_before();
