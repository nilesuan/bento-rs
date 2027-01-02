-- no-transaction
-- A name is unique in its tenant. Once tenants are on, `bento migrate` drops
-- the constraint that makes it unique in the whole deployment.
CREATE UNIQUE INDEX CONCURRENTLY policies_tenant_name_key ON access.policies (tenant_id, name);
