//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use async_graphql::{ComplexObject, Enum, InputObject, SimpleObject};
use chrono::{DateTime, Utc};
use kernel::AppError;
use orders_application::{OrderStatus, OrderView, PlaceOrderInput};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use web::graphql_error;

/// `PLACED` or `CANCELLED`, the same in JSON and GraphQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Enum)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[graphql(name = "OrderStatus")]
pub enum OrderStatusDto {
    Placed,
    Cancelled,
}

impl From<OrderStatus> for OrderStatusDto {
    fn from(status: OrderStatus) -> Self {
        match status {
            OrderStatus::Placed => Self::Placed,
            OrderStatus::Cancelled => Self::Cancelled,
        }
    }
}

/// An order.
#[derive(Debug, Clone, Serialize, SimpleObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Order", complex)]
pub struct OrderDto {
    pub id: Uuid,
    pub customer_id: Uuid,
    #[graphql(skip)]
    pub total_cents: i64,
    pub status: OrderStatusDto,
    pub placed_at: DateTime<Utc>,
    pub cancelled_at: Option<DateTime<Utc>>,
}

#[ComplexObject]
impl OrderDto {
    /// The total, in cents.
    async fn total_cents(&self) -> async_graphql::Result<i32> {
        // Legacy orders can still expose their metadata and REST total.
        i32::try_from(self.total_cents).map_err(|_| {
            graphql_error(AppError::internal(
                "stored order total does not fit in GraphQL Int",
            ))
        })
    }
}

impl From<OrderView> for OrderDto {
    fn from(order: OrderView) -> Self {
        Self {
            id: order.id,
            customer_id: order.customer_id,
            total_cents: order.total_cents,
            status: order.status.into(),
            placed_at: order.placed_at,
            cancelled_at: order.cancelled_at,
        }
    }
}

/// Body of `POST /api/v1/orders`, input of the `placeOrder` mutation. The
/// customer is the signed-in user. Unknown fields are refused, as GraphQL
/// refuses them: a client that still sends `customerId` learns that it is
/// not used, rather than have the order placed for the caller.
#[derive(Debug, Clone, Deserialize, InputObject)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[graphql(name = "PlaceOrderInput")]
pub struct PlaceOrderRequest {
    /// The total, in cents: from 1 to 2147483647, the largest `Int`.
    pub total_cents: i64,
}

impl From<PlaceOrderRequest> for PlaceOrderInput {
    fn from(request: PlaceOrderRequest) -> Self {
        Self {
            total_cents: request.total_cents,
        }
    }
}
