//! Orders use cases, one file each.

mod cancel_order;
mod get_order;
mod list_customer_orders;
mod place_order;
mod view;

use std::sync::Arc;

use kernel::Clock;
use orders_domain::{CustomerDirectory, OrderRepository};

pub use cancel_order::CancelOrder;
pub use get_order::GetOrder;
pub use list_customer_orders::ListCustomerOrders;
/// Re-exported so transports can map it without depending on the domain.
pub use orders_domain::OrderStatus;
pub use place_order::{PlaceOrder, PlaceOrderInput};
pub use view::OrderView;

/// Every orders use case, cloned into each transport (REST, GraphQL).
#[derive(Clone)]
pub struct OrdersUseCases {
    pub place_order: PlaceOrder,
    pub get_order: GetOrder,
    pub list_customer_orders: ListCustomerOrders,
    pub cancel_order: CancelOrder,
}

impl OrdersUseCases {
    pub fn new(
        orders: Arc<dyn OrderRepository>,
        customers: Arc<dyn CustomerDirectory>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            place_order: PlaceOrder::new(orders.clone(), customers, clock.clone()),
            get_order: GetOrder::new(orders.clone()),
            list_customer_orders: ListCustomerOrders::new(orders.clone()),
            cancel_order: CancelOrder::new(orders, clock),
        }
    }
}

/// Test doubles shared by the use-case tests.
#[cfg(test)]
mod testing {
    use async_trait::async_trait;
    use chrono::DateTime;
    use kernel::{Actor, AppError, FixedClock};
    use orders_domain::{CustomerDirectory, CustomerId};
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
        FixedClock(DateTime::from_timestamp(1_767_225_600, 0).unwrap())
    }

    /// A signed-in customer without special permissions.
    pub fn customer(id: Uuid) -> Actor {
        Actor::user(id, Vec::<String>::new())
    }
}
