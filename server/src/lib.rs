//! The composition root.
//!
//! This is the only crate that knows every module and every adapter. It
//! decides which implementation answers each port ([`Modules`]), builds the
//! GraphQL schema and the HTTP router ([`App`]), and owns process concerns
//! (configuration, startup, shutdown, health). Modules never depend on it.

mod app;
mod graphql;
mod modules;

pub use app::App;
pub use graphql::{AppSchema, Mutation, Query, build_schema};
pub use modules::{Modules, migrators};
