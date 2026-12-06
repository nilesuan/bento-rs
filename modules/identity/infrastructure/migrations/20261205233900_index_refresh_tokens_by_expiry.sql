-- no-transaction
-- The retention sweep deletes refresh tokens that expired long ago, the
-- oldest first (ADR 0039).
CREATE INDEX CONCURRENTLY refresh_tokens_expires_at_idx ON identity.refresh_tokens (expires_at);
