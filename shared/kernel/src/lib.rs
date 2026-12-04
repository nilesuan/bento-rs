//! Shared kernel: the few types every module agrees on.
//!
//! Nothing here performs I/O or knows about HTTP, GraphQL or SQL. Keep it
//! small: a type belongs here only when several modules need the same meaning.

mod actor;
mod authorization;
mod clock;
mod error;
mod features;
mod page;
#[cfg(feature = "testing")]
pub mod testing;

pub use actor::Actor;
pub use authorization::{
    AccessRequest, Action, Authorizer, BuiltInPolicy, ConditionKey, Decision, ModuleAccess, denied,
};
pub use clock::{Clock, FixedClock, SystemClock};
pub use error::{AppError, ErrorKind};
pub use features::{Feature, FeatureFlags};
pub use page::{Cursor, CursorKey, Direction, Page, PageRequest, TimeAndId};
