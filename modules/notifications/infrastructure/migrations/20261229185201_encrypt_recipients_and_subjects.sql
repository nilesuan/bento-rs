-- Whom an email is to, what it is about, and what the mail server answered,
-- which can quote the address, are encrypted (ADR 0184). `recipient` is then
-- empty, and `subject` and `last_error` are null, unless APP_ENCRYPTION is
-- `both` or `off`.
SET LOCAL lock_timeout = '5s';
ALTER TABLE notifications.notifications
    ADD COLUMN encrypted_recipient BYTEA,
    -- A code of the address, in lower case, that only the module's key makes.
    -- The emails to someone are found by it.
    ADD COLUMN recipient_fingerprint BYTEA,
    ADD COLUMN encrypted_subject BYTEA,
    ADD COLUMN encrypted_last_error BYTEA;

-- A release from before this writes the readable columns alone: why a try
-- failed, that nothing did any more, or that the text is gone, since the
-- email was sent. What is encrypted beside one is then of the value before,
-- which would count again as soon as only encrypted ones do. So it goes, and
-- its fingerprint with it. What this release writes, it encrypts anew each
-- time, and that stays. So does the channel: the emails that a release from
-- before changes are on `email`, which is right for a text that is readable,
-- and for one that is gone. This does for all four what the function of this
-- name did for the text.
--
-- What is encrypted of the text opens only beside the recipient and the
-- subject that it was written with. So it goes too where one of them changes
-- and the text is readable as well, which then counts alone. Where it is not,
-- it stays, and the email is not sent.
--
-- Nor does any of the four open without the version of the key that made it.
-- A build from after `encrypted_body` came, and before this, knows of
-- `key_version` and not of the three that are new here: it takes it out once
-- an email is sent or given up on, and would leave those three encrypted for
-- good. So each value goes where `key_version` changes too, if it is readable
-- as well.
CREATE OR REPLACE FUNCTION notifications.drop_the_value_before() RETURNS trigger
    LANGUAGE plpgsql
AS $$
DECLARE
    dropped BOOLEAN := FALSE;
BEGIN
    IF NEW.encrypted_body = OLD.encrypted_body
       AND (NEW.body IS DISTINCT FROM OLD.body
            OR (NEW.body <> ''
                AND (NEW.recipient IS DISTINCT FROM OLD.recipient
                     OR NEW.subject IS DISTINCT FROM OLD.subject
                     OR NEW.key_version IS DISTINCT FROM OLD.key_version))) THEN
        NEW.encrypted_body := NULL;
        dropped := TRUE;
    END IF;
    IF NEW.encrypted_recipient = OLD.encrypted_recipient
       AND (NEW.recipient IS DISTINCT FROM OLD.recipient
            OR (NEW.recipient <> ''
                AND NEW.key_version IS DISTINCT FROM OLD.key_version)) THEN
        NEW.encrypted_recipient := NULL;
        NEW.recipient_fingerprint := NULL;
        dropped := TRUE;
    END IF;
    IF NEW.encrypted_subject = OLD.encrypted_subject
       AND (NEW.subject IS DISTINCT FROM OLD.subject
            OR (NEW.subject IS NOT NULL
                AND NEW.key_version IS DISTINCT FROM OLD.key_version)) THEN
        NEW.encrypted_subject := NULL;
        dropped := TRUE;
    END IF;
    IF NEW.encrypted_last_error = OLD.encrypted_last_error
       AND (NEW.last_error IS DISTINCT FROM OLD.last_error
            OR (NEW.last_error IS NOT NULL
                AND NEW.key_version IS DISTINCT FROM OLD.key_version)) THEN
        NEW.encrypted_last_error := NULL;
        dropped := TRUE;
    END IF;
    -- Once nothing there needs the key any more, the row is as one from
    -- before.
    IF dropped
       AND num_nonnulls(NEW.encrypted_body, NEW.encrypted_recipient,
                        NEW.encrypted_subject, NEW.encrypted_last_error) = 0 THEN
        NEW.key_version := NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE TRIGGER notifications_drop_the_value_before
    BEFORE UPDATE OF body, recipient, subject, last_error, key_version
    ON notifications.notifications
    FOR EACH ROW
    WHEN (
        OLD.body IS DISTINCT FROM NEW.body
        OR OLD.recipient IS DISTINCT FROM NEW.recipient
        OR OLD.subject IS DISTINCT FROM NEW.subject
        OR OLD.last_error IS DISTINCT FROM NEW.last_error
        OR OLD.key_version IS DISTINCT FROM NEW.key_version
    )
    EXECUTE FUNCTION notifications.drop_the_value_before();
