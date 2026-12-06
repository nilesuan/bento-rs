-- no-transaction
-- Tagged email is erased by account id; legacy mail still uses the recipient index.
CREATE INDEX CONCURRENTLY notifications_account_idx
    ON notifications.notifications (account_id)
    WHERE account_id IS NOT NULL;
