use async_trait::async_trait;
use kernel::{AppError, Page, PageRequest};

use crate::{CustomerId, Order, OrderId};

/// Where orders are kept. Implemented in `orders-infrastructure`.
#[async_trait]
pub trait OrderRepository: Send + Sync {
    async fn insert(&self, order: &Order) -> Result<(), AppError>;

    /// Saves the changes to an existing order. Fails with
    /// [`OrderError::NotFound`](crate::OrderError::NotFound) if it does not exist.
    async fn update(&self, order: &Order) -> Result<(), AppError>;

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
    /// Authoritative check for placement; holds the account until insert finishes.
    async fn admit(&self, id: CustomerId) -> Result<Option<kernel::UserPermit>, AppError>;

    async fn exists(&self, id: CustomerId) -> Result<bool, AppError>;
}
