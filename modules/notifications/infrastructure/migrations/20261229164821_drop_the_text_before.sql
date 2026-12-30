-- A release from before the text of an email was encrypted writes `body`
-- alone: it empties it, once the email is sent. What is encrypted beside it is
-- then of the text before, which would count again as soon as only encrypted
-- ones do. So it goes, and the row is as one from before. What this release
-- writes is encrypted anew each time, so it stays.
SET LOCAL lock_timeout = '5s';

CREATE FUNCTION notifications.drop_the_value_before() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.encrypted_body = OLD.encrypted_body THEN
        NEW.encrypted_body := NULL;
        NEW.key_version := NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER notifications_drop_the_value_before
    BEFORE UPDATE OF body ON notifications.notifications
    FOR EACH ROW
    WHEN (OLD.body IS DISTINCT FROM NEW.body)
    EXECUTE FUNCTION notifications.drop_the_value_before();
