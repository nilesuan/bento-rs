-- no-transaction
-- As notifications_readable_recipient_idx, for what a mail server answered.
CREATE INDEX CONCURRENTLY notifications_readable_last_error_idx
    ON notifications.notifications (id)
    WHERE last_error IS NOT NULL;
