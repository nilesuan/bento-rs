-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for emails whose address is still
-- readable (ADR 0184). There is none by then.
CREATE INDEX CONCURRENTLY notifications_readable_recipient_idx
    ON notifications.notifications (id)
    WHERE recipient <> '';
