use std::sync::Arc;

use kernel::{AppError, PageRequest};
use orders_domain::{CustomerId, OrderRepository};
use uuid::Uuid;

use crate::OrderView;

/// Lists a customer's orders, oldest first.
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
        customer_id: Uuid,
        page: PageRequest,
    ) -> Result<Vec<OrderView>, AppError> {
        let orders = self
            .orders
            .list_by_customer(CustomerId::from_uuid(customer_id), page)
            .await?;
        Ok(orders.iter().map(OrderView::from).collect())
    }
}
