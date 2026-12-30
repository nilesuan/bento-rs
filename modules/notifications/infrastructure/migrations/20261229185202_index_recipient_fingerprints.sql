-- no-transaction
-- Erasing a deleted user, and an operator, find the emails to an address by
-- it (ADR 0184). `notifications_recipient_idx` stays beside it, for while
-- addresses are readable.
CREATE INDEX CONCURRENTLY notifications_recipient_fingerprint_idx
    ON notifications.notifications (recipient_fingerprint);
