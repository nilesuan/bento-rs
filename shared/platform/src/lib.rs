//! Runtime plumbing shared by the binary and the infrastructure crates:
//! configuration, the switches, the settings of a project's own, telemetry,
//! each module's database and cache, the keys that encrypt what a module
//! keeps there, whose rows a task reads and writes, and which errors say that
//! a database is only busy.

pub mod busy;
pub mod cache;
pub mod config;
pub mod crypto;
pub mod database;
pub mod environment;
pub mod hosts;
pub mod resources;
pub mod switches;
pub mod telemetry;
pub mod tenants;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
