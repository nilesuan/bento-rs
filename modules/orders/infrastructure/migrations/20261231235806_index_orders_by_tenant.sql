-- no-transaction
-- Finds all that a tenant has, as erasing it does.
CREATE INDEX CONCURRENTLY orders_tenant_idx ON orders.orders (tenant_id, placed_at, id);
