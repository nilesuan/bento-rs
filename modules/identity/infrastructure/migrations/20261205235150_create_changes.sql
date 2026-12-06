-- Who created and deleted service accounts, and created and revoked their
-- client secrets, and when (ADR 0041): one row for each, written in the
-- transaction of the change itself. Append-only: nothing updates or deletes
-- a row, and rows are kept for good.
--
-- Ids and resource names only: no personal data, no secret, no hash. The
-- actor and the principal are ids, with no foreign key, so that a record
-- outlives the service account it names, and an actor from another module
-- (AGENTS.md, rule 4).

CREATE TABLE identity.changes (
    -- Made by the domain: a version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    changed_at TIMESTAMPTZ NOT NULL,
    actor_kind TEXT NOT NULL
        CHECK (actor_kind IN ('anonymous', 'user', 'service_account', 'system')),
    -- The user or service account that made it; null for the system and
    -- anonymous callers.
    actor_id UUID,
    -- The action the use case asked about: identity:RevokeClientSecret.
    action TEXT NOT NULL,
    -- What it acted on: urn:bento::identity:service-account/<id>.
    resource TEXT NOT NULL,
    -- The other resource it made or revoked: the client secret.
    related TEXT,
    -- The service account it concerned.
    principal_id UUID,
    CHECK ((actor_id IS NULL) = (actor_kind IN ('anonymous', 'system')))
);

-- Every change, a page at a time, the newest first; and the same, filtered
-- by who made it, whom it concerned, and what it acted on or made.
CREATE INDEX changes_changed_at_idx ON identity.changes (changed_at, id);
CREATE INDEX changes_actor_id_idx ON identity.changes (actor_id, changed_at, id);
CREATE INDEX changes_principal_id_idx ON identity.changes (principal_id, changed_at, id);
CREATE INDEX changes_resource_idx ON identity.changes (resource, changed_at, id);
CREATE INDEX changes_related_idx ON identity.changes (related, changed_at, id);
