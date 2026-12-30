-- no-transaction
-- As jobs_readable_payload_idx, for why a job failed.
CREATE INDEX CONCURRENTLY jobs_readable_last_error_idx
    ON jobs.jobs (id)
    WHERE last_error IS NOT NULL;
