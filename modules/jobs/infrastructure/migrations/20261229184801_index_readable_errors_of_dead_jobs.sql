-- no-transaction
-- As jobs_readable_payload_idx, for why a job died.
CREATE INDEX CONCURRENTLY dead_jobs_readable_error_idx
    ON jobs.dead_jobs (id)
    WHERE error IS NOT NULL;
