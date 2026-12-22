//! Orders domain: placing and cancelling orders.
//!
//! It knows nothing about the users module. A customer is an id that the
//! [`CustomerDirectory`] port can vouch for; in the server, a bridge answers
//! that port with the users module's contract.
//!
//! A cancel of someone else's order is recorded with it, and the records
//! are read through a [`ChangeLog`] (ADR 0054).

pub mod authorization;
mod error;
pub mod features;
mod order;
mod ports;

pub use error::OrderError;
pub use order::{CustomerId, MAX_TOTAL_CENTS, Order, OrderId, OrderStatus};
pub use ports::{ChangeLog, CustomerDirectory, OrderRepository};
