-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for rows that are not signed, and a
-- change of the module's key for those that its new version has not signed
-- yet (ADR 0182).
CREATE INDEX CONCURRENTLY connected_apps_key_version_idx
    ON identity.connected_apps (key_version);
