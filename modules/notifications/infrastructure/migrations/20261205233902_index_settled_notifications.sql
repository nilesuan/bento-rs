-- no-transaction
-- The retention sweep deletes notifications sent or given up on long ago,
-- the oldest first (ADR 0039). For those, next_attempt_at is the end of the
-- lease of their last try, by which they were settled.
CREATE INDEX CONCURRENTLY notifications_settled_idx
    ON notifications.notifications (next_attempt_at)
    WHERE status IN ('sent', 'failed');
