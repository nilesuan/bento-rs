-- Jobs unique by a key (ADR 0086): while a job of a kind with a key waits
-- or runs, queuing another of that kind with that key queues nothing.
--
-- The key a module gives a job is kept as its SHA-256 hash only, so that a
-- key built from an email or another personal value leaves none here. Only
-- the expand step: a nullable column and a new table, which the running
-- release does not know, and leaves alone.
SET LOCAL lock_timeout = '5s';

-- The key of a job waiting in this queue (JOBS_QUEUE=postgres), carried
-- with it so that each claim gives it back; null for a job unique by
-- nothing. A broker's message carries it in its body instead.
ALTER TABLE jobs.jobs ADD COLUMN unique_key bytea;

-- Which job holds each key, whatever queue the jobs wait in. Taking a key
-- is one INSERT ... ON CONFLICT on the unique index, so that two instances
-- never both take it. A key is deleted when its job succeeds, fails for
-- good or dies. It expires a minute after a dispatch takes it
-- (jobs_domain::QUEUING_HOLD), or, once its job is queued, when the job
-- has been due, or its lease over, for an hour (KEY_HOLD): a dispatch then
-- takes it over.
CREATE TABLE jobs.unique_keys (
    -- Made by the adapter: a version 7 UUID (ADR 0028). Callers look a key
    -- up by its kind and hash.
    id uuid PRIMARY KEY,
    kind text NOT NULL,
    key_hash bytea NOT NULL CHECK (octet_length(key_hash) = 32),
    job_id uuid NOT NULL,
    -- False while the dispatch that took the key queues the job, which may
    -- fail: another dispatch waits to see, and never counts on the job.
    queued boolean NOT NULL,
    expires_at timestamptz NOT NULL,
    UNIQUE (kind, key_hash)
);
