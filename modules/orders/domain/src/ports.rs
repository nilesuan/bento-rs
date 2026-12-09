use async_trait::async_trait;
use kernel::{AppError, Page, PageRequest};

use crate::{CustomerId, Order, OrderId, OrderStatus};

/// Where orders are kept. Implemented in `orders-infrastructure`.
#[async_trait]
pub trait OrderRepository: Send + Sync {
    async fn insert(&self, order: &Order) -> Result<(), AppError>;

    /// Saves the changes to an existing order, which was read with the
    /// status `read`, only if the stored order still has it. Fails with
    /// [`OrderError::NotFound`](crate::OrderError::NotFound) if it does not
    /// exist, and with
    /// [`OrderError::ChangedConcurrently`](crate::OrderError::ChangedConcurrently),
    /// saving nothing, if another request changed its status since: a change
    /// decided on what was read never overwrites one made since.
    async fn update(&self, order: &Order, read: OrderStatus) -> Result<(), AppError>;

    async fn find_by_id(&self, id: OrderId) -> Result<Option<Order>, AppError>;

    /// A page of a customer's orders, newest first: by when they were
    /// placed, then by id ([`TimeAndId`](kernel::TimeAndId)).
    async fn list_by_customer(
        &self,
        customer_id: CustomerId,
        page: PageRequest,
    ) -> Result<Page<Order>, AppError>;

    /// Deletes every order of the customer, whatever its status: the
    /// customer was deleted. Returns how many there were.
    async fn delete_by_customer(&self, customer_id: CustomerId) -> Result<u64, AppError>;
}

/// Tells the orders module whether a customer exists.
///
/// Orders states what it needs in its own terms; it does not depend on the
/// users module. In the server, the users module answers, through a bridge
/// (`server/src/bridges/orders.rs`), and `orders-infrastructure` can cache
/// the answers.
#[async_trait]
pub trait CustomerDirectory: Send + Sync {
    async fn exists(&self, id: CustomerId) -> Result<bool, AppError>;
}
