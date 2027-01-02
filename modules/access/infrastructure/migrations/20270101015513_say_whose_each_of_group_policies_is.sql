-- As access.policies.tenant_id: that of the row whose list it is on.
SET LOCAL lock_timeout = '5s';

ALTER TABLE access.group_policies
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';
