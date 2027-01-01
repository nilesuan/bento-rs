use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest};
use orders_domain::{
    ChangeLog, CustomerId, Order, OrderError, OrderId, OrderRepository, OrderStatus,
};
use platform::tenants::Apart;

/// [`OrderRepository`] and [`ChangeLog`] kept in memory, for tests and for
/// running the server without a database. Behaves like
/// [`PgOrderRepository`](crate::PgOrderRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryOrderRepository {
    /// For each tenant, its orders, and the records of those cancelled by
    /// someone other than their customer, in one lock, so that a cancel and
    /// its record are saved together.
    state: Arc<Apart<RwLock<State>>>,
}

#[derive(Debug, Default)]
struct State {
    orders: Vec<Order>,
    changes: Vec<Change>,
}

#[async_trait]
impl OrderRepository for InMemoryOrderRepository {
    async fn insert(&self, order: &Order) -> Result<(), AppError> {
        let state = self.state.own();
        let mut state = state.write().unwrap_or_else(PoisonError::into_inner);
        state.orders.push(order.clone());
        Ok(())
    }

    async fn update(
        &self,
        order: &Order,
        read: OrderStatus,
        change: Option<&Change>,
    ) -> Result<(), AppError> {
        // Compared and replaced under one lock, as Postgres does in one
        // transaction.
        let state = self.state.own();
        let mut state = state.write().unwrap_or_else(PoisonError::into_inner);
        let State { orders, changes } = &mut *state;
        let stored = orders
            .iter_mut()
            .find(|stored| stored.id() == order.id())
            .ok_or(OrderError::NotFound)?;
        if stored.status() != read {
            return Err(OrderError::ChangedConcurrently.into());
        }
        if let Some(change) = change {
            // Refused before anything changes, as Postgres refuses the
            // record and rolls the update back with it.
            if changes.iter().any(|existing| existing.id == change.id) {
                return Err(AppError::internal(format!(
                    "a change with id {} exists",
                    change.id
                )));
            }
            changes.push(change.clone());
        }
        *stored = order.clone();
        Ok(())
    }

    async fn find_by_id(&self, id: OrderId) -> Result<Option<Order>, AppError> {
        let state = self.state.own();
        let state = state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.orders.iter().find(|order| order.id() == id).cloned())
    }

    async fn list_by_customer(
        &self,
        customer_id: CustomerId,
        page: PageRequest,
    ) -> Result<Page<Order>, AppError> {
        let state = self.state.own();
        let state = state.read().unwrap_or_else(PoisonError::into_inner);
        let mine = state
            .orders
            .iter()
            .filter(|order| order.customer_id() == customer_id);
        // Newest first, in Postgres's order. Only the page's orders are
        // copied.
        Ok(page
            .read(mine, |order| crate::postgres::sort_key(order))?
            .map(Order::clone))
    }

    async fn delete_by_customer(&self, customer_id: CustomerId) -> Result<u64, AppError> {
        let state = self.state.own();
        let mut state = state.write().unwrap_or_else(PoisonError::into_inner);
        let before = state.orders.len();
        state
            .orders
            .retain(|order| order.customer_id() != customer_id);
        Ok(u64::try_from(before - state.orders.len()).unwrap_or(u64::MAX))
    }
}

#[async_trait]
impl ChangeLog for InMemoryOrderRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let state = self.state.own();
        let state = state.read().unwrap_or_else(PoisonError::into_inner);
        let changes = state
            .changes
            .iter()
            .filter(|change| filter.matches(change))
            .cloned();
        page.read(changes, Change::sort_key)
    }
}
