use async_trait::async_trait;
use kernel::{AppError, PageRequest};

use crate::{CustomerId, Order, OrderId};

/// Where orders are kept. Implemented in `orders-infrastructure`.
#[async_trait]
pub trait OrderRepository: Send + Sync {
    async fn insert(&self, order: &Order) -> Result<(), AppError>;

    /// Saves the changes to an existing order. Fails with
    /// [`OrderError::NotFound`](crate::OrderError::NotFound) if it does not exist.
    async fn update(&self, order: &Order) -> Result<(), AppError>;

    async fn find_by_id(&self, id: OrderId) -> Result<Option<Order>, AppError>;

    /// A customer's orders, oldest first.
    async fn list_by_customer(
        &self,
        customer_id: CustomerId,
        page: PageRequest,
    ) -> Result<Vec<Order>, AppError>;
}

/// Tells the orders module whether a customer exists.
///
/// Orders states what it needs in its own terms; it does not depend on the
/// users module. `orders-infrastructure` implements this port on top of
/// `users-contracts`, and `server` wires the two together.
#[async_trait]
pub trait CustomerDirectory: Send + Sync {
    async fn exists(&self, id: CustomerId) -> Result<bool, AppError>;
}
