//! Runtime plumbing shared by the binary and the infrastructure crates:
//! configuration, the switches, the settings of a project's own, telemetry,
//! and each module's database and cache.

pub mod cache;
pub mod config;
pub mod database;
pub mod environment;
pub mod resources;
pub mod switches;
pub mod telemetry;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
