SET LOCAL lock_timeout = '5s';
ALTER TABLE notifications.notifications ADD COLUMN account_id UUID;
