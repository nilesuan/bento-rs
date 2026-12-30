-- An identity at the provider leads to the user that the server linked it to:
-- whoever changes the table cannot point theirs at another (ADR 0182).
SET LOCAL lock_timeout = '5s';
ALTER TABLE identity.external_identities
    -- The version of the module's key that signed the row, or 0 where it has
    -- no signature. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ADD COLUMN signature BYTEA;
