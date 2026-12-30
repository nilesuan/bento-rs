-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for rows that are not encrypted,
-- and a change of the module's key for those that its new version has not
-- encrypted yet (ADR 0180).
CREATE INDEX CONCURRENTLY files_key_version_idx
    ON files.files (key_version);
