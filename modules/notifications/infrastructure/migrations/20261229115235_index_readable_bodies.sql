-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for emails whose text is still
-- readable (ADR 0180). Nearly every row's text is empty: it is, once the
-- email was sent or given up on, and while it waits encrypted.
CREATE INDEX CONCURRENTLY notifications_readable_body_idx
    ON notifications.notifications (id)
    WHERE body <> '';
