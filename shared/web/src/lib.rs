//! Transport helpers shared by every module's `api` crate.
//!
//! - [`ApiError`] turns a [`kernel::AppError`] into an RFC 9457 problem
//!   details response; [`graphql_error`] turns it into a GraphQL error.
//! - [`Json`], [`Path`] and [`Query`] replace axum's extractors so that bad
//!   input is rejected in that same format. Always use these.

mod error;
mod extract;

pub use error::{ApiError, ApiResult, graphql_error};
pub use extract::{Json, Path, Query};
