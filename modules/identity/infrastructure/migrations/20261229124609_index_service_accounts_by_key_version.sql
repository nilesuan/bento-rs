-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for rows that are not signed, and a
-- change of the module's key for those that its new version has not signed
-- yet (ADR 0182).
CREATE INDEX CONCURRENTLY service_accounts_key_version_idx
    ON identity.service_accounts (key_version);
