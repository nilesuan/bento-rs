-- Who set each feature's rollout, and when (ADR 0049): one row for each
-- rollout an admin set, written in the transaction that saved it. Rows
-- are kept for good. Nothing updates, deletes or truncates them, and the
-- trigger below refuses to (ADR 0046).
--
-- Ids and resource names only: no personal data, no secret. The actor is
-- an id from the module that keeps it, so there is no foreign key to it
-- (AGENTS.md, rule 4), and a record outlives what it names.

CREATE TABLE features.changes (
    -- Made by the domain: a version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    changed_at TIMESTAMPTZ NOT NULL,
    actor_kind TEXT NOT NULL
        CHECK (actor_kind IN ('anonymous', 'user', 'service_account', 'system')),
    -- The user or service account that made it; null for the system and
    -- anonymous callers.
    actor_id UUID,
    -- The action the use case asked about: features:UpdateFeature.
    action TEXT NOT NULL,
    -- What it acted on: urn:bento::features:feature/orders:Reorder.
    resource TEXT NOT NULL,
    -- The other resource it linked or unlinked, as in every module's
    -- records (platform::database::record_change); a rollout links none.
    related TEXT,
    -- The user or service account it gave something to or took it from;
    -- a rollout names none.
    principal_id UUID,
    CHECK ((actor_id IS NULL) = (actor_kind IN ('anonymous', 'system')))
);

-- Every change, a page at a time, the newest first; and the same, filtered
-- by who made it, whom it concerned, and what it acted on or linked.
CREATE INDEX changes_changed_at_idx ON features.changes (changed_at, id);
CREATE INDEX changes_actor_id_idx ON features.changes (actor_id, changed_at, id);
CREATE INDEX changes_principal_id_idx ON features.changes (principal_id, changed_at, id);
CREATE INDEX changes_resource_idx ON features.changes (resource, changed_at, id);
CREATE INDEX changes_related_idx ON features.changes (related, changed_at, id);

-- A statement trigger, so that an attempt is refused even when it would
-- match no row, and TRUNCATE with it. Only DDL gets past it, by the
-- table's owner, which is the server's login, or a superuser.
CREATE FUNCTION features.refuse_change_edits() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'features.changes is append-only: % is refused (ADR 0046)', TG_OP;
END;
$$;

CREATE TRIGGER changes_refuse_edits
    BEFORE UPDATE OR DELETE OR TRUNCATE ON features.changes
    FOR EACH STATEMENT EXECUTE FUNCTION features.refuse_change_edits();

-- A session whose session_replication_role is replica, which a superuser
-- may set, skips every trigger but those enabled ALWAYS.
ALTER TABLE features.changes ENABLE ALWAYS TRIGGER changes_refuse_edits;
