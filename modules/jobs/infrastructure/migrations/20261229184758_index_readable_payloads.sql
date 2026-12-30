-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for jobs whose payload is still
-- readable (ADR 0184). None is by then.
CREATE INDEX CONCURRENTLY jobs_readable_payload_idx
    ON jobs.jobs (id)
    WHERE payload IS NOT NULL;
