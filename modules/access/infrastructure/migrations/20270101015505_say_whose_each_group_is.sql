-- As access.policies.tenant_id.
SET LOCAL lock_timeout = '5s';

ALTER TABLE access.groups
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';
