use std::sync::Arc;

use kernel::AppError;
use orders_domain::{OrderError, OrderId, OrderRepository};
use uuid::Uuid;

use crate::OrderView;

/// Fetches one order. Fails with `orders.not_found` if there is none.
#[derive(Clone)]
pub struct GetOrder {
    orders: Arc<dyn OrderRepository>,
}

impl GetOrder {
    pub fn new(orders: Arc<dyn OrderRepository>) -> Self {
        Self { orders }
    }

    pub async fn execute(&self, id: Uuid) -> Result<OrderView, AppError> {
        self.orders
            .find_by_id(OrderId::from_uuid(id))
            .await?
            .map(|order| OrderView::from(&order))
            .ok_or_else(|| OrderError::NotFound.into())
    }
}
