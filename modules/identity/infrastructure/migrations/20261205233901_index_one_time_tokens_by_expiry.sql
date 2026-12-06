-- no-transaction
-- The retention sweep deletes email-link tokens that expired long ago, the
-- oldest first (ADR 0039).
CREATE INDEX CONCURRENTLY one_time_tokens_expires_at_idx ON identity.one_time_tokens (expires_at);
