-- A service account counts only as the server made it, by its name and
-- description, by which admins tell one from another (ADR 0182).
SET LOCAL lock_timeout = '5s';
ALTER TABLE identity.service_accounts
    -- The version of the module's key that signed the row, or 0 where it has
    -- no signature. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ADD COLUMN signature BYTEA;
