-- The hash of a password is encrypted, tied to its account, so that a hash
-- that somebody else puts there counts for nothing (ADR 0182).
-- `password_hash` then stays empty, unless APP_ENCRYPTION is `both` or `off`.
SET LOCAL lock_timeout = '5s';

ALTER TABLE identity.credentials
    ADD COLUMN encrypted_password_hash BYTEA,
    -- The version of the module's key that encrypted the hash, or 0 where it
    -- is readable. Rows from before have none.
    ADD COLUMN key_version INTEGER;

-- A release from before this, which changes a password while APP_ENCRYPTION
-- is `both`, writes the readable hash alone, and so does whoever takes one
-- away. The encrypted one is then of the password before, which would count
-- again as soon as only encrypted ones do. So it goes, and the row is as one
-- from before.
CREATE FUNCTION identity.drop_the_hash_before() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    NEW.encrypted_password_hash := NULL;
    NEW.key_version := NULL;
    RETURN NEW;
END;
$$;

CREATE TRIGGER credentials_drop_the_hash_before
    BEFORE UPDATE ON identity.credentials
    FOR EACH ROW
    WHEN (
        NEW.password_hash <> OLD.password_hash
        AND NEW.encrypted_password_hash = OLD.encrypted_password_hash
    )
    EXECUTE FUNCTION identity.drop_the_hash_before();
