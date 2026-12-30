-- The signature of a policy covers all of its row: whoever can change the
-- database cannot change what a policy says (ADR 0182).
SET LOCAL lock_timeout = '5s';
ALTER TABLE access.policies
    -- The version of the module's key that signed the row, or 0 where
    -- APP_ENCRYPTION was `off`. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ADD COLUMN signature BYTEA;
