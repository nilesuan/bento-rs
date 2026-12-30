-- An app counts only as its person let it in: whoever changes the table
-- cannot point it at another user or another part of the API (ADR 0182).
SET LOCAL lock_timeout = '5s';
ALTER TABLE identity.connected_apps
    -- The version of the module's key that signed the row, or 0 where it has
    -- no signature. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ADD COLUMN signature BYTEA;
