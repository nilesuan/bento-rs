-- no-transaction
-- Erasing a deleted user finds the emails addressed to them (ADR 0042).
CREATE INDEX CONCURRENTLY notifications_recipient_idx
    ON notifications.notifications (lower(recipient));
