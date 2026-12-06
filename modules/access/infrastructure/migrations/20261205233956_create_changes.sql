-- Who changed what admins and callers may do, and when (ADR 0041): one row
-- for each change to a policy, a role or a group, or to what a principal
-- holds, written in the transaction of the change itself. Append-only:
-- nothing updates or deletes a row, and rows are kept for good.
--
-- Ids and resource names only: no personal data, no secret. The actor and
-- the principal are ids from the module that keeps them, so there is no
-- foreign key to them (AGENTS.md, rule 4), and a record outlives what it
-- names.

CREATE TABLE access.changes (
    -- Made by the domain: a version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    changed_at TIMESTAMPTZ NOT NULL,
    actor_kind TEXT NOT NULL
        CHECK (actor_kind IN ('anonymous', 'user', 'service_account', 'system')),
    -- The user or service account that made it; null for the system and
    -- anonymous callers.
    actor_id UUID,
    -- The action the use case asked about: access:AssignRole.
    action TEXT NOT NULL,
    -- What it acted on: urn:bento::access:role/admin.
    resource TEXT NOT NULL,
    -- The other resource it linked or unlinked: the policy attached.
    related TEXT,
    -- The user or service account it gave something to or took it from.
    principal_id UUID,
    CHECK ((actor_id IS NULL) = (actor_kind IN ('anonymous', 'system')))
);

-- Every change, a page at a time, the newest first; and the same, filtered
-- by who made it, whom it concerned, and what it acted on or linked.
CREATE INDEX changes_changed_at_idx ON access.changes (changed_at, id);
CREATE INDEX changes_actor_id_idx ON access.changes (actor_id, changed_at, id);
CREATE INDEX changes_principal_id_idx ON access.changes (principal_id, changed_at, id);
CREATE INDEX changes_resource_idx ON access.changes (resource, changed_at, id);
CREATE INDEX changes_related_idx ON access.changes (related, changed_at, id);
