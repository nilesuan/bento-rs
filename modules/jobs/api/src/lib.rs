//! Jobs transport adapters: REST routes ([`router`]) and the jobs part of
//! the GraphQL schema ([`JobsQuery`], [`JobsMutation`]). Only dead jobs are
//! exposed: the queue is the worker's business.

mod dto;
mod graphql;
mod rest;

pub use dto::DeadJobDto;
pub use graphql::{JobsMutation, JobsQuery};
pub use rest::router;
