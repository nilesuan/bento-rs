//! Runtime plumbing shared by the binary and the infrastructure crates:
//! configuration, telemetry, and each module's database and cache.

pub mod cache;
pub mod config;
pub mod database;
pub mod resources;
pub mod telemetry;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
