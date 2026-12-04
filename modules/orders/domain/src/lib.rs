//! Orders domain: placing and cancelling orders.
//!
//! It knows nothing about the users module. A customer is an id that the
//! [`CustomerDirectory`] port can vouch for; `orders-infrastructure` answers
//! that port using the users module's public contract.

mod error;
mod order;
pub mod permissions;
mod ports;

pub use error::OrderError;
pub use order::{CustomerId, Order, OrderId, OrderStatus};
pub use ports::{CustomerDirectory, OrderRepository};
