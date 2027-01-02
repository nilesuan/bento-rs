-- As access.policies.tenant_id. A tenant has a row of a built-in role too, once
-- its admin attached a policy to it or took one off: its lists say which.
SET LOCAL lock_timeout = '5s';

ALTER TABLE access.roles
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';
