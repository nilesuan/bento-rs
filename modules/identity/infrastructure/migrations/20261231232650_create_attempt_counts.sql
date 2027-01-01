-- How often each caller, and each account, was tried of late: signing in,
-- signing up, asking for an email or for a token (ADR 0038). Kept here where
-- the module has no cache server (ADR 0232), so that every instance counts
-- together.
--
-- Unlogged: a count waits for no disk and no replica. Postgres empties the
-- table after a crash, and on a replica that takes over, and each count then
-- starts again.

CREATE UNLOGGED TABLE identity.attempt_counts (
    -- Made by the adapter: a version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    -- What is counted, as a keyed hash (HMAC-SHA-256): the kind of attempt,
    -- and the address it came from or the email or account it was at.
    key BYTEA NOT NULL UNIQUE CHECK (octet_length(key) = 32),
    -- How many there were since the first one of the window.
    attempts BIGINT NOT NULL,
    -- When the count starts again, by this server's clock.
    window_ends_at TIMESTAMPTZ NOT NULL
);

-- The sweep.
CREATE INDEX attempt_counts_window_ends_at_idx
    ON identity.attempt_counts (window_ends_at);
