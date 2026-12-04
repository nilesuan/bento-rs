use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use kernel::{AppError, PageRequest};
use orders_domain::{CustomerId, Order, OrderError, OrderId, OrderRepository};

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

    async fn update(&self, order: &Order) -> Result<(), AppError> {
        let mut orders = self.orders.write().unwrap_or_else(PoisonError::into_inner);
        let stored = orders
            .iter_mut()
            .find(|stored| stored.id() == order.id())
            .ok_or(OrderError::NotFound)?;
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
    ) -> Result<Vec<Order>, AppError> {
        let orders = self.orders.read().unwrap_or_else(PoisonError::into_inner);
        let mut mine: Vec<&Order> = orders
            .iter()
            .filter(|order| order.customer_id() == customer_id)
            .collect();
        // Oldest first, as in Postgres: by placement time, then by id.
        mine.sort_by_key(|order| (order.placed_at(), order.id()));
        Ok(mine
            .into_iter()
            .skip(page.offset() as usize)
            .take(page.limit() as usize)
            .cloned()
            .collect())
    }
}
