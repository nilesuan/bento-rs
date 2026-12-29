-- Every row from before is on the one channel that there was.
SET LOCAL lock_timeout = '5s';
ALTER TABLE notifications.notifications VALIDATE CONSTRAINT notifications_channel_check;
