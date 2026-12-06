//! Orders domain: placing and cancelling orders.
//!
//! It knows nothing about the users module. A customer is an id that the
//! [`CustomerDirectory`] port can vouch for; in the server, a bridge answers
//! that port with the users module's contract.

pub mod authorization;
mod error;
pub mod features;
mod order;
mod ports;

pub use error::OrderError;
pub use order::{CustomerId, MAX_TOTAL_CENTS, Order, OrderId, OrderStatus};
pub use ports::{CustomerDirectory, OrderRepository};
