-- Who deleted each user, and when (ADR 0049): one row for each account
-- deleted, written in the transaction that deleted it. Rows are kept for
-- good, after the user is gone. Nothing updates, deletes or truncates
-- them, and the trigger below refuses to (ADR 0046).
--
-- Ids and resource names only: no name, no address, no secret. There is
-- no foreign key: a record outlives the user it names, and the actor may
-- be a service account, which another module keeps (AGENTS.md, rule 4).

CREATE TABLE users.changes (
    -- Made by the domain: a version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    changed_at TIMESTAMPTZ NOT NULL,
    actor_kind TEXT NOT NULL
        CHECK (actor_kind IN ('anonymous', 'user', 'service_account', 'system')),
    -- The user or service account that made it; null for the system and
    -- anonymous callers.
    actor_id UUID,
    -- The action the use case asked about: users:DeleteUser.
    action TEXT NOT NULL,
    -- What it acted on: urn:bento::users:user/<id>.
    resource TEXT NOT NULL,
    -- The other resource it linked or unlinked, as in every module's
    -- records (platform::database::record_change); a deletion links none.
    related TEXT,
    -- The user or service account it gave something to or took it from:
    -- the user deleted.
    principal_id UUID,
    CHECK ((actor_id IS NULL) = (actor_kind IN ('anonymous', 'system')))
);

-- Every change, a page at a time, the newest first; and the same, filtered
-- by who made it, whom it concerned, and what it acted on or linked.
CREATE INDEX changes_changed_at_idx ON users.changes (changed_at, id);
CREATE INDEX changes_actor_id_idx ON users.changes (actor_id, changed_at, id);
CREATE INDEX changes_principal_id_idx ON users.changes (principal_id, changed_at, id);
CREATE INDEX changes_resource_idx ON users.changes (resource, changed_at, id);
CREATE INDEX changes_related_idx ON users.changes (related, changed_at, id);

-- A statement trigger, so that an attempt is refused even when it would
-- match no row, and TRUNCATE with it. Only DDL gets past it, by the
-- table's owner, which is the server's login, or a superuser.
CREATE FUNCTION users.refuse_change_edits() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'users.changes is append-only: % is refused (ADR 0046)', TG_OP;
END;
$$;

CREATE TRIGGER changes_refuse_edits
    BEFORE UPDATE OR DELETE OR TRUNCATE ON users.changes
    FOR EACH STATEMENT EXECUTE FUNCTION users.refuse_change_edits();

-- A session whose session_replication_role is replica, which a superuser
-- may set, skips every trigger but those enabled ALWAYS.
ALTER TABLE users.changes ENABLE ALWAYS TRIGGER changes_refuse_edits;
