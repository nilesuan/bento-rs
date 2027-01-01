-- The tenant whose policy it is, or all zeros for the deployment itself
-- (ADR 0220), which has the built-in ones of every tenant (ADR 0221). While
-- tenants are off, nothing else is there.
SET LOCAL lock_timeout = '5s';

ALTER TABLE access.policies
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';
