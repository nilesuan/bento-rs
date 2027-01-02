-- The tenant whose file it is, or all zeros for the deployment itself
-- (ADR 0220). While tenants are off, nothing else is there, and no statement
-- names it.
SET LOCAL lock_timeout = '5s';

ALTER TABLE files.files
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';

-- As before, and where the tenant changes too, beside which alone the name
-- that is encrypted opens.
CREATE OR REPLACE TRIGGER files_drop_the_value_before
    BEFORE UPDATE OF name, owner_id, blob_key, tenant_id ON files.files
    FOR EACH ROW
    WHEN (OLD.name IS DISTINCT FROM NEW.name
          OR (NEW.name IS NOT NULL
              AND (OLD.owner_id IS DISTINCT FROM NEW.owner_id
                   OR OLD.blob_key IS DISTINCT FROM NEW.blob_key
                   OR OLD.tenant_id IS DISTINCT FROM NEW.tenant_id)))
    EXECUTE FUNCTION files.drop_the_value_before();
