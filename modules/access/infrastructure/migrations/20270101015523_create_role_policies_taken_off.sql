-- The policies that the code ships with a built-in role, and that a tenant's
-- admin took off it (ADR 0221). Such a policy holds in every tenant without a
-- row of the tenant's, so what is to be kept is that it does not hold here.
SET LOCAL lock_timeout = '5s';

CREATE TABLE access.role_policies_taken_off (
    -- The tenant's row of the built-in role.
    role_id UUID NOT NULL REFERENCES access.roles (id) ON DELETE CASCADE,
    -- No cascade: the code takes the policy off each list, and signs that,
    -- before it deletes it (ADR 0182).
    policy_id UUID NOT NULL REFERENCES access.policies (id),
    taken_off_at TIMESTAMPTZ NOT NULL,
    tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000',
    PRIMARY KEY (role_id, policy_id)
);

CREATE INDEX role_policies_taken_off_policy_id_idx
    ON access.role_policies_taken_off (policy_id);
CREATE INDEX role_policies_taken_off_tenant_idx
    ON access.role_policies_taken_off (tenant_id, role_id);
