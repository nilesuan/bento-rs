-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for files whose name is still
-- readable (ADR 0184). None is by then.
CREATE INDEX CONCURRENTLY files_readable_name_idx
    ON files.files (id)
    WHERE name IS NOT NULL;
