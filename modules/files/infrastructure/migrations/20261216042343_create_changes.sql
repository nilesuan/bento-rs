-- Who deleted another user's file, and when (ADR 0054): one row for each
-- file deleted by someone other than its owner, written in the transaction
-- that deleted its record. Owners' deletions of their own files, and an
-- erasure's of a deleted user's (ADR 0049), are not recorded. Rows are kept
-- for good, after the file and its owner are gone. Nothing updates, deletes
-- or truncates them, and the trigger below refuses to (ADR 0046).
--
-- Ids and resource names only: no file name, no content type, no secret.
-- There is no foreign key: a record outlives the file it names, and the
-- actor and the owner are users or service accounts, which other modules
-- keep (AGENTS.md, rule 4).

CREATE TABLE files.changes (
    -- Made by the domain: a version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    changed_at TIMESTAMPTZ NOT NULL,
    actor_kind TEXT NOT NULL
        CHECK (actor_kind IN ('anonymous', 'user', 'service_account', 'system')),
    -- The user or service account that made it; null for the system and
    -- anonymous callers.
    actor_id UUID,
    -- The action the use case asked about: files:DeleteFile.
    action TEXT NOT NULL,
    -- What it acted on: urn:bento::files:file/<id>.
    resource TEXT NOT NULL,
    -- The other resource it linked or unlinked, as in every module's
    -- records (platform::database::record_change); a deletion links none.
    related TEXT,
    -- The user or service account it gave something to or took it from:
    -- the file's owner.
    principal_id UUID,
    CHECK ((actor_id IS NULL) = (actor_kind IN ('anonymous', 'system')))
);

-- Every change, a page at a time, the newest first; and the same, filtered
-- by who made it, whom it concerned, and what it acted on or linked.
CREATE INDEX changes_changed_at_idx ON files.changes (changed_at, id);
CREATE INDEX changes_actor_id_idx ON files.changes (actor_id, changed_at, id);
CREATE INDEX changes_principal_id_idx ON files.changes (principal_id, changed_at, id);
CREATE INDEX changes_resource_idx ON files.changes (resource, changed_at, id);
CREATE INDEX changes_related_idx ON files.changes (related, changed_at, id);

-- A statement trigger, so that an attempt is refused even when it would
-- match no row, and TRUNCATE with it. Only DDL gets past it, by the
-- table's owner, which is the server's login, or a superuser.
CREATE FUNCTION files.refuse_change_edits() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'files.changes is append-only: % is refused (ADR 0046)', TG_OP;
END;
$$;

CREATE TRIGGER changes_refuse_edits
    BEFORE UPDATE OR DELETE OR TRUNCATE ON files.changes
    FOR EACH STATEMENT EXECUTE FUNCTION files.refuse_change_edits();

-- A session whose session_replication_role is replica, which a superuser
-- may set, skips every trigger but those enabled ALWAYS.
ALTER TABLE files.changes ENABLE ALWAYS TRIGGER changes_refuse_edits;
