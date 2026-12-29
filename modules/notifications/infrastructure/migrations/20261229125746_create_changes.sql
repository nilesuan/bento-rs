-- Who changed what in the module, and when. So far that is each version of
-- the key that encrypts its values (ADR 0181): one row, written in the
-- transaction that made the version. Rows are kept for good. Nothing updates,
-- deletes or truncates them, and the trigger below refuses to (ADR 0046).
--
-- Ids and resource names only: nothing of the key.

CREATE TABLE notifications.changes (
    -- A version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    changed_at TIMESTAMPTZ NOT NULL,
    actor_kind TEXT NOT NULL
        CHECK (actor_kind IN ('anonymous', 'user', 'service_account', 'system')),
    -- The user or service account that made it; null for the system and
    -- anonymous callers.
    actor_id UUID,
    -- What was done: notifications:MakeKey.
    action TEXT NOT NULL,
    -- What it was done to: urn:bento::notifications:key/<version>.
    resource TEXT NOT NULL,
    -- The other resource it linked or unlinked, as in every module's
    -- records (platform::database::record_change); a key links none.
    related TEXT,
    -- The user or service account it gave something to or took it from: a
    -- key is nobody's.
    principal_id UUID,
    CHECK ((actor_id IS NULL) = (actor_kind IN ('anonymous', 'system')))
);

-- Every change, a page at a time, the newest first; and the same, filtered
-- by who made it, whom it concerned, and what it acted on or linked.
CREATE INDEX changes_changed_at_idx ON notifications.changes (changed_at, id);
CREATE INDEX changes_actor_id_idx ON notifications.changes (actor_id, changed_at, id);
CREATE INDEX changes_principal_id_idx ON notifications.changes (principal_id, changed_at, id);
CREATE INDEX changes_resource_idx ON notifications.changes (resource, changed_at, id);
CREATE INDEX changes_related_idx ON notifications.changes (related, changed_at, id);

-- A statement trigger, so that an attempt is refused even when it would
-- match no row, and TRUNCATE with it. Only DDL gets past it, by the
-- table's owner, which is the server's login, or a superuser.
CREATE FUNCTION notifications.refuse_change_edits() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'notifications.changes is append-only: % is refused (ADR 0046)', TG_OP;
END;
$$;

CREATE TRIGGER changes_refuse_edits
    BEFORE UPDATE OR DELETE OR TRUNCATE ON notifications.changes
    FOR EACH STATEMENT EXECUTE FUNCTION notifications.refuse_change_edits();

-- A session whose session_replication_role is replica, which a superuser
-- may set, skips every trigger but those enabled ALWAYS.
ALTER TABLE notifications.changes ENABLE ALWAYS TRIGGER changes_refuse_edits;
