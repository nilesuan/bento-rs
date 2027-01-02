//! Shared kernel: the few types every module agrees on.
//!
//! Nothing here performs I/O or knows about HTTP, GraphQL or SQL. Keep it
//! small: a type belongs here only when several modules need the same meaning.

mod actor;
mod audit;
mod authorization;
mod clock;
mod document;
mod erasure;
mod error;
mod features;
mod jobs;
mod page;
mod quiet;
mod retention;
mod schedules;
mod tenant;
#[cfg(feature = "testing")]
pub mod testing;
mod timestamp;
pub mod webhooks;

pub use actor::Actor;
pub use audit::{Author, Change, ChangeFilter, ChangeRecords};
pub use authorization::{
    AccessRequest, Action, Authorizer, BuiltInPolicy, ConditionKey, Decider, Decision,
    ModuleAccess, Permissions, ResourceType, URN_PREFIX, urn,
};
pub use clock::{Clock, FixedClock, SystemClock};
pub use erasure::{ErasedUser, UserEraser};
pub use error::{AppError, ErrorKind};
pub use features::{Feature, FeatureFlags};
pub use jobs::{Job, JobHandler, JobKind, Jobs, NewJob};
pub use page::{Cursor, CursorKey, Direction, Page, PageRequest, TimeAndId};
pub use quiet::{LOG_EVERY, QuietPeriods};
pub use retention::{Sweep, SweptBatch};
pub use schedules::{Schedule, ScheduledRun, Weekday, When};
pub use tenant::{NotATenant, TenantId};
pub use timestamp::{OutOfRangeError, ParseTimeError, SecondsFormat, TimeDelta, Timestamp};
