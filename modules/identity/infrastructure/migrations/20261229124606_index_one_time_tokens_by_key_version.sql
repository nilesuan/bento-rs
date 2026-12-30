-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for rows that are not signed, and a
-- change of the module's key for those that its new version has not signed
-- yet (ADR 0182).
CREATE INDEX CONCURRENTLY one_time_tokens_key_version_idx
    ON identity.one_time_tokens (key_version);
