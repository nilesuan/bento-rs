use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use kernel::{AppError, Page, PageRequest};
use orders_domain::{CustomerId, Order, OrderError, OrderId, OrderRepository, OrderStatus};

/// [`OrderRepository`] kept in memory, for tests and for running the server
/// without a database. Behaves like [`PgOrderRepository`](crate::PgOrderRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryOrderRepository {
    orders: Arc<RwLock<Vec<Order>>>,
}

#[async_trait]
impl OrderRepository for InMemoryOrderRepository {
    async fn insert(&self, order: &Order) -> Result<(), AppError> {
        let mut orders = self.orders.write().unwrap_or_else(PoisonError::into_inner);
        orders.push(order.clone());
        Ok(())
    }

    async fn update(&self, order: &Order, read: OrderStatus) -> Result<(), AppError> {
        // Compared and replaced under one lock, as Postgres does in one
        // statement.
        let mut orders = self.orders.write().unwrap_or_else(PoisonError::into_inner);
        let stored = orders
            .iter_mut()
            .find(|stored| stored.id() == order.id())
            .ok_or(OrderError::NotFound)?;
        if stored.status() != read {
            return Err(OrderError::ChangedConcurrently.into());
        }
        *stored = order.clone();
        Ok(())
    }

    async fn find_by_id(&self, id: OrderId) -> Result<Option<Order>, AppError> {
        let orders = self.orders.read().unwrap_or_else(PoisonError::into_inner);
        Ok(orders.iter().find(|order| order.id() == id).cloned())
    }

    async fn list_by_customer(
        &self,
        customer_id: CustomerId,
        page: PageRequest,
    ) -> Result<Page<Order>, AppError> {
        let orders = self.orders.read().unwrap_or_else(PoisonError::into_inner);
        let mine = orders
            .iter()
            .filter(|order| order.customer_id() == customer_id);
        // Newest first, in Postgres's order. Only the page's orders are
        // copied.
        Ok(page
            .read(mine, |order| crate::postgres::sort_key(order))?
            .map(Order::clone))
    }

    async fn delete_by_customer(&self, customer_id: CustomerId) -> Result<u64, AppError> {
        let mut orders = self.orders.write().unwrap_or_else(PoisonError::into_inner);
        let before = orders.len();
        orders.retain(|order| order.customer_id() != customer_id);
        Ok(u64::try_from(before - orders.len()).unwrap_or(u64::MAX))
    }
}
