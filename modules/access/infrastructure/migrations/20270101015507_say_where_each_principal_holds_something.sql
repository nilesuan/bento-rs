-- As access.policies.tenant_id. Somebody has a row for each tenant where they
-- hold something, beside the deployment's, whose id is their own. That of a
-- tenant's comes from the tenant and their id, and the lists go by it, so that
-- what they hold in one is never taken for what they hold in another.
SET LOCAL lock_timeout = '5s';

ALTER TABLE access.principals
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000',
    -- Who it is, in the row of a tenant's. To show it: what somebody holds is
    -- found by the id of the row.
    ADD COLUMN principal_id UUID;
