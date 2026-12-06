-- no-transaction
-- Erasing a deleted user finds the emails about their account (ADR 0042).
CREATE INDEX CONCURRENTLY notifications_account_idx
    ON notifications.notifications (account_id);
