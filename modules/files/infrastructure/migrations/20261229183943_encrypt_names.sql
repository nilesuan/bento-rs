-- The name that a person gave a file is encrypted (ADR 0184), tied to the
-- file's owner and to where its content is. `name` is then null, unless
-- APP_ENCRYPTION is `both` or `off`: a release from before, which knows of no
-- null there, fails on such a row.
SET LOCAL lock_timeout = '5s';
ALTER TABLE files.files
    ADD COLUMN encrypted_name BYTEA,
    -- The version of the module's key that encrypted the row's name, or 0
    -- where it is readable. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ALTER COLUMN name DROP NOT NULL;

-- Whoever gives a file another name with SQL, as nothing in Bento does,
-- writes `name` alone. What is encrypted beside it is then the name before,
-- and goes, so that the two never say different things, and the row is as one
-- from before. It goes too where the owner or the place of the content
-- changes, beside which alone it opens, and `name` holds the name as well.
-- Where that holds none, it stays, and the file has no name that opens.
CREATE FUNCTION files.drop_the_value_before() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.encrypted_name IS NOT NULL
       AND NEW.encrypted_name IS NOT DISTINCT FROM OLD.encrypted_name THEN
        NEW.encrypted_name := NULL;
        NEW.key_version := NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER files_drop_the_value_before
    BEFORE UPDATE OF name, owner_id, blob_key ON files.files
    FOR EACH ROW
    WHEN (OLD.name IS DISTINCT FROM NEW.name
          OR (NEW.name IS NOT NULL
              AND (OLD.owner_id IS DISTINCT FROM NEW.owner_id
                   OR OLD.blob_key IS DISTINCT FROM NEW.blob_key)))
    EXECUTE FUNCTION files.drop_the_value_before();
