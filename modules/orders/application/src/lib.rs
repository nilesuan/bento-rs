//! Orders use cases, one file each, [`EraseCustomerOrders`], which erases a
//! deleted user's orders, and the records of the orders that someone other
//! than their customer cancelled, for the audit module.

mod cancel_order;
mod change_records;
mod erase_customer;
mod get_order;
mod list_customer_orders;
mod place_order;
mod reorder;
mod view;

use std::sync::Arc;

use kernel::{Authorizer, ChangeRecords, Clock, FeatureFlags, UserEraser};
use orders_domain::{ChangeLog, CustomerDirectory, OrderRepository};

use crate::change_records::Records;

pub use cancel_order::CancelOrder;
pub use erase_customer::EraseCustomerOrders;
pub use get_order::GetOrder;
pub use list_customer_orders::ListCustomerOrders;
/// Re-exported so transports can map it without depending on the domain.
pub use orders_domain::OrderStatus;
pub use place_order::{PlaceOrder, PlaceOrderInput};
pub use reorder::Reorder;
pub use view::OrderView;

/// Every orders use case, cloned into each transport (REST, GraphQL).
#[derive(Clone)]
pub struct OrdersUseCases {
    pub place_order: PlaceOrder,
    pub get_order: GetOrder,
    pub list_customer_orders: ListCustomerOrders,
    pub cancel_order: CancelOrder,
    /// Behind the `orders:Reorder` feature.
    pub reorder: Reorder,
    erase_customer_orders: EraseCustomerOrders,
    changes: Arc<dyn ChangeLog>,
}

impl OrdersUseCases {
    /// `authorizer` decides what each caller may do, and `features` which
    /// features are on for them: the access and features modules', in the
    /// server. `changes` reads the records that `orders` saves with each
    /// cancel of someone else's order.
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        features: Arc<dyn FeatureFlags>,
        orders: Arc<dyn OrderRepository>,
        changes: Arc<dyn ChangeLog>,
        customers: Arc<dyn CustomerDirectory>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let place_order =
            PlaceOrder::new(authorizer.clone(), orders.clone(), customers, clock.clone());
        let get_order = GetOrder::new(authorizer.clone(), orders.clone());
        Self {
            reorder: Reorder::new(features, get_order.clone(), place_order.clone()),
            place_order,
            get_order,
            list_customer_orders: ListCustomerOrders::new(authorizer.clone(), orders.clone()),
            cancel_order: CancelOrder::new(authorizer, orders.clone(), clock),
            erase_customer_orders: EraseCustomerOrders::new(orders),
            changes,
        }
    }

    /// What erases a deleted user's data in the module: `server` gives it
    /// to the users module (ADR 0042).
    pub fn user_eraser(&self) -> Arc<dyn UserEraser> {
        Arc::new(self.erase_customer_orders.clone())
    }

    /// The records of the orders that someone other than their customer
    /// cancelled: `server` gives them to the audit module, for admins' one
    /// list of changes (ADR 0047). The module has no list of its own.
    pub fn change_records(&self) -> Arc<dyn ChangeRecords> {
        Arc::new(Records(self.changes.clone()))
    }
}

/// Test doubles shared by the use-case tests. Authorization is faked with
/// `kernel::testing::FakeAuthorizer`: these tests check which question a
/// use case asks and what it does with each answer. What the real policies
/// allow is tested end to end, in `server/tests/api/`.
#[cfg(test)]
mod testing {
    use async_trait::async_trait;
    use kernel::{Actor, AppError, FixedClock, Timestamp};
    use orders_domain::{CustomerDirectory, CustomerId, Order, OrderRepository};
    use orders_infrastructure::InMemoryOrderRepository;
    use uuid::Uuid;

    /// A [`CustomerDirectory`] that knows a fixed set of customers.
    pub struct KnownCustomers(pub Vec<Uuid>);

    #[async_trait]
    impl CustomerDirectory for KnownCustomers {
        async fn exists(&self, id: CustomerId) -> Result<bool, AppError> {
            Ok(self.0.contains(&id.as_uuid()))
        }
    }

    pub fn clock() -> FixedClock {
        FixedClock(Timestamp::from_timestamp(1_767_225_600, 0).unwrap())
    }

    /// A signed-in customer.
    pub fn customer(id: Uuid) -> Actor {
        Actor::user(id)
    }

    /// An order of `customer`, already stored.
    pub async fn stored_order(orders: &InMemoryOrderRepository, customer: Uuid) -> Order {
        let order = Order::place(CustomerId::from_uuid(customer), 4_200, clock().0).unwrap();
        orders.insert(&order).await.unwrap();
        order
    }
}
