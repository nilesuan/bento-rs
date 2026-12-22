use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest};

use crate::{CustomerId, Order, OrderId, OrderStatus};

/// Where orders are kept. Implemented in `orders-infrastructure`.
#[async_trait]
pub trait OrderRepository: Send + Sync {
    async fn insert(&self, order: &Order) -> Result<(), AppError>;

    /// Saves the changes to an existing order, which was read with the
    /// status `read`, only if the stored order still has it, and `change`,
    /// the record of the action that made them, if there is one, in the
    /// same transaction (ADR 0054). Fails with
    /// [`OrderError::NotFound`](crate::OrderError::NotFound) if it does not
    /// exist, and with
    /// [`OrderError::ChangedConcurrently`](crate::OrderError::ChangedConcurrently)
    /// if another request changed its status since, saving nothing either
    /// way, the record included: a change decided on what was read never
    /// overwrites one made since.
    async fn update(
        &self,
        order: &Order,
        read: OrderStatus,
        change: Option<&Change>,
    ) -> Result<(), AppError>;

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

/// The records of the orders that someone other than their customer
/// cancelled (ADR 0054). Read only: nothing changes or deletes a record.
#[async_trait]
pub trait ChangeLog: Send + Sync {
    /// The changes that `filter` lists, the newest first, a page at a time.
    /// May lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError>;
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
