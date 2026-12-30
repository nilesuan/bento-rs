-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for rows that are not encrypted, and a
-- change of the module's key for those that its new version has not encrypted
-- yet (ADR 0182).
CREATE INDEX CONCURRENTLY credentials_key_version_idx
    ON identity.credentials (key_version);
