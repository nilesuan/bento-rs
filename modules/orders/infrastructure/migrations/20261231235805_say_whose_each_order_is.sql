-- Whose each order is: a tenant's, or with zeros the deployment's own, as each
-- is while tenants are off (ADR 0220). No statement names the column. Once
-- tenants are on, `bento migrate` has Postgres fill it, and hide the row from
-- every other tenant.
SET LOCAL lock_timeout = '5s';

ALTER TABLE orders.orders
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';
