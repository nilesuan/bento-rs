use std::sync::Arc;

use kernel::{Actor, AppError, PageRequest};
use orders_domain::{CustomerId, OrderRepository, permissions};
use uuid::Uuid;

use crate::OrderView;

/// Lists a customer's orders, oldest first: the signed-in user's own when no
/// customer is given. Another customer's orders need
/// [`permissions::READ_ANY_ORDER`].
#[derive(Clone)]
pub struct ListCustomerOrders {
    orders: Arc<dyn OrderRepository>,
}

impl ListCustomerOrders {
    pub fn new(orders: Arc<dyn OrderRepository>) -> Self {
        Self { orders }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        customer_id: Option<Uuid>,
        page: PageRequest,
    ) -> Result<Vec<OrderView>, AppError> {
        let customer_id = match customer_id {
            Some(id) => id,
            None => actor.require_user()?,
        };
        if !actor.is(customer_id) {
            actor.require(permissions::READ_ANY_ORDER)?;
        }
        let orders = self
            .orders
            .list_by_customer(CustomerId::from_uuid(customer_id), page)
            .await?;
        Ok(orders.iter().map(OrderView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use kernel::ErrorKind;
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::testing::customer;

    #[tokio::test]
    async fn another_customers_orders_need_the_permission() {
        let list = ListCustomerOrders::new(Arc::new(InMemoryOrderRepository::default()));
        let ada = Uuid::now_v7();

        assert!(
            list.execute(&customer(ada), None, PageRequest::default())
                .await
                .is_ok()
        );
        let err = list
            .execute(&customer(Uuid::now_v7()), Some(ada), PageRequest::default())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Forbidden);
        let support = Actor::user(Uuid::now_v7(), ["orders.read_any"]);
        assert!(
            list.execute(&support, Some(ada), PageRequest::default())
                .await
                .is_ok()
        );
    }
}
