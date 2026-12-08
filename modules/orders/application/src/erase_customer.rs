use std::sync::Arc;

use async_trait::async_trait;
use kernel::{AppError, ErasedUser, UserEraser};
use orders_domain::{CustomerId, OrderRepository};

/// The orders module's [`UserEraser`]: deletes every order of a customer
/// who was deleted, cancelled or not.
///
/// A project whose orders must be kept, such as for its accounts, keeps
/// them here instead, without what names the customer, and says so in its
/// privacy notice (ADR 0042).
///
/// The cache of the customers that exist may still say, for up to its ten
/// minutes, that the customer does: their access tokens are refused by
/// then, so nobody can place an order as them.
#[derive(Clone)]
pub struct EraseCustomerOrders {
    orders: Arc<dyn OrderRepository>,
}

impl EraseCustomerOrders {
    pub fn new(orders: Arc<dyn OrderRepository>) -> Self {
        Self { orders }
    }
}

#[async_trait]
impl UserEraser for EraseCustomerOrders {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.orders
            .delete_by_customer(CustomerId::from_uuid(user.id))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use orders_domain::Order;
    use orders_infrastructure::InMemoryOrderRepository;
    use uuid::Uuid;

    use super::*;
    use crate::testing::clock;

    #[tokio::test]
    async fn deletes_every_order_of_the_customer_and_no_one_elses() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        let place = |customer| Order::place(CustomerId::from_uuid(customer), 1_000, clock().0);
        let (adas, bobs) = (place(ada).unwrap(), place(bob).unwrap());
        let mut cancelled = place(ada).unwrap();
        cancelled.cancel(clock().0).unwrap();
        for order in [&adas, &cancelled, &bobs] {
            orders.insert(order).await.unwrap();
        }
        let eraser = EraseCustomerOrders::new(orders.clone());
        let user = ErasedUser {
            id: ada,
            email: "ada@example.com".to_owned(),
            until: kernel::Clock::now(&kernel::SystemClock),
            deleted_by: kernel::Author::System,
        };

        eraser.erase_user(&user).await.unwrap();
        eraser.erase_user(&user).await.unwrap();

        assert_eq!(orders.find_by_id(adas.id()).await.unwrap(), None);
        assert_eq!(orders.find_by_id(cancelled.id()).await.unwrap(), None);
        assert_eq!(orders.find_by_id(bobs.id()).await.unwrap(), Some(bobs));
    }
}
