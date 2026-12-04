//! Shared kernel: the few types every module agrees on.
//!
//! Nothing here performs I/O or knows about HTTP, GraphQL or SQL. Keep it
//! small: a type belongs here only when several modules need the same meaning.

mod actor;
mod clock;
mod error;
mod page;

pub use actor::{Actor, Permission};
pub use clock::{Clock, FixedClock, SystemClock};
pub use error::{AppError, ErrorKind};
pub use page::PageRequest;
