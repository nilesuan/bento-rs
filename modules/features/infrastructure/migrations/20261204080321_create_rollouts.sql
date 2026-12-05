-- The features module owns every table in the `features` schema. A feature
-- without a row here is off: a row is written only when an admin sets who
-- the feature is on for.
CREATE TABLE features.rollouts (
    -- Made by the adapter when it writes the feature's first rollout, a
    -- version 7 UUID (ADR 0028); the rollout is looked up by its feature.
    id         UUID PRIMARY KEY,
    -- The feature's name, as its module declares it: orders:Reorder.
    feature    TEXT NOT NULL UNIQUE CHECK (char_length(feature) BETWEEN 3 AND 128),
    -- On for every caller, signed in or not.
    everyone   BOOLEAN NOT NULL,
    -- On for this share of signed-in users (features_domain::bucket).
    percent    SMALLINT NOT NULL CHECK (percent BETWEEN 0 AND 100),
    -- On for these users: users-module ids. Deliberately no foreign key:
    -- modules never reference each other's tables.
    users      UUID[] NOT NULL CHECK (cardinality(users) <= 1000),
    updated_at TIMESTAMPTZ NOT NULL,
    -- Who set it: a users-module id, or NULL for the system.
    updated_by UUID
);
