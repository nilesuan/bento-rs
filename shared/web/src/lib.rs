//! Transport helpers shared by every module's `api` crate.
//!
//! - [`ApiError`] turns a [`kernel::AppError`] into an RFC 9457 problem
//!   details response; [`graphql_error`] turns it into a GraphQL error.
//! - [`Json`], [`Path`], [`Query`] and [`Bytes`] replace axum's extractors
//!   so that bad input is rejected in that same format. Always use these.
//! - [`CurrentActor`] and [`graphql_actor`] give handlers and resolvers the
//!   caller, to pass to use cases.

mod actor;
mod error;
mod extract;

pub use actor::{CurrentActor, graphql_actor};
pub use error::{ApiError, ApiResult, graphql_error};
pub use extract::{Bytes, Json, Path, Query};
