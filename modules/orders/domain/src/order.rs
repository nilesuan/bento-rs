use std::fmt;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::OrderError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OrderId(Uuid);

impl OrderId {
    /// A new, time-ordered (UUIDv7) id.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for OrderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Who placed an order. This is the orders module's own idea of a customer;
/// that it happens to be a users-module id is an infrastructure detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CustomerId(Uuid);

impl CustomerId {
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderStatus {
    Placed,
    Cancelled,
}

/// The largest total an order may have, in cents: 2,147,483,647, the
/// largest `Int` that GraphQL allows (32 bits), so that `totalCents` can
/// always be sent.
pub const MAX_TOTAL_CENTS: i64 = i32::MAX as i64;

/// An order. Fields are private so every `Order` is valid: create one with
/// [`Order::place`], change it through its methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    id: OrderId,
    customer_id: CustomerId,
    total_cents: i64,
    status: OrderStatus,
    placed_at: DateTime<Utc>,
    cancelled_at: Option<DateTime<Utc>>,
}

impl Order {
    /// Places an order. The total is in cents, positive and at most
    /// [`MAX_TOTAL_CENTS`].
    pub fn place(
        customer_id: CustomerId,
        total_cents: i64,
        now: DateTime<Utc>,
    ) -> Result<Self, OrderError> {
        if total_cents <= 0 {
            return Err(OrderError::InvalidTotal);
        }
        if total_cents > MAX_TOTAL_CENTS {
            return Err(OrderError::TotalTooLarge);
        }
        Ok(Self {
            id: OrderId::generate(),
            customer_id,
            total_cents,
            status: OrderStatus::Placed,
            placed_at: now,
            cancelled_at: None,
        })
    }

    /// Cancels the order. An order can only be cancelled once.
    pub fn cancel(&mut self, now: DateTime<Utc>) -> Result<(), OrderError> {
        match self.status {
            OrderStatus::Placed => {
                self.status = OrderStatus::Cancelled;
                self.cancelled_at = Some(now);
                Ok(())
            }
            OrderStatus::Cancelled => Err(OrderError::AlreadyCancelled),
        }
    }

    /// Rebuilds an order from storage. For repository adapters only.
    pub fn restore(
        id: OrderId,
        customer_id: CustomerId,
        total_cents: i64,
        status: OrderStatus,
        placed_at: DateTime<Utc>,
        cancelled_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            id,
            customer_id,
            total_cents,
            status,
            placed_at,
            cancelled_at,
        }
    }

    pub fn id(&self) -> OrderId {
        self.id
    }

    pub fn customer_id(&self) -> CustomerId {
        self.customer_id
    }

    pub fn total_cents(&self) -> i64 {
        self.total_cents
    }

    pub fn status(&self) -> OrderStatus {
        self.status
    }

    pub fn placed_at(&self) -> DateTime<Utc> {
        self.placed_at
    }

    pub fn cancelled_at(&self) -> Option<DateTime<Utc>> {
        self.cancelled_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_767_225_600, 0).unwrap()
    }

    fn customer() -> CustomerId {
        CustomerId::from_uuid(Uuid::now_v7())
    }

    #[test]
    fn a_new_order_is_placed() {
        let order = Order::place(customer(), 4_200, now()).unwrap();

        assert_eq!(order.status(), OrderStatus::Placed);
        assert_eq!(order.total_cents(), 4_200);
        assert_eq!(order.cancelled_at(), None);
    }

    #[test]
    fn the_total_must_be_positive() {
        for total in [0, -1] {
            assert_eq!(
                Order::place(customer(), total, now()),
                Err(OrderError::InvalidTotal)
            );
        }
    }

    #[test]
    fn the_total_fits_in_graphqls_int() {
        let largest = Order::place(customer(), 2_147_483_647, now()).unwrap();

        assert_eq!(largest.total_cents(), MAX_TOTAL_CENTS);
        for total in [MAX_TOTAL_CENTS + 1, i64::MAX] {
            assert_eq!(
                Order::place(customer(), total, now()),
                Err(OrderError::TotalTooLarge)
            );
        }
    }

    #[test]
    fn an_order_can_be_cancelled_once() {
        let mut order = Order::place(customer(), 100, now()).unwrap();

        order.cancel(now()).unwrap();
        assert_eq!(order.status(), OrderStatus::Cancelled);
        assert_eq!(order.cancelled_at(), Some(now()));

        assert_eq!(order.cancel(now()), Err(OrderError::AlreadyCancelled));
    }
}
