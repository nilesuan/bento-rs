-- no-transaction
CREATE INDEX CONCURRENTLY group_members_tenant_idx ON access.group_members (tenant_id, principal_id);
