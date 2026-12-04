//! The composition root.
//!
//! This is the only crate that knows every module and every adapter. It
//! decides which implementation answers each port ([`Modules`]), builds the
//! GraphQL schema and the HTTP router ([`App`]), resolves the caller of
//! each request (`auth.rs`), runs background work
//! ([`deliver_notifications`]), and owns process concerns (configuration,
//! startup, shutdown, health, and each request's telemetry). Modules never
//! depend on it.

mod app;
mod auth;
mod bridges;
mod graphql;
mod modules;
mod observability;
mod worker;

pub use app::App;
pub use auth::ClientIp;
pub use graphql::{AppSchema, Mutation, Query, build_schema};
pub use modules::{Authentication, Modules, Settings, migrations, module_names};
pub use worker::{POLL_INTERVAL, deliver_notifications};
