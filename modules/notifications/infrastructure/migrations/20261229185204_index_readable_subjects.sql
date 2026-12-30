-- no-transaction
-- As notifications_readable_recipient_idx, for a subject.
CREATE INDEX CONCURRENTLY notifications_readable_subject_idx
    ON notifications.notifications (id)
    WHERE subject IS NOT NULL;
