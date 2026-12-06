//! Users transport adapters: REST routes ([`router`]) and the users parts of
//! the GraphQL schema ([`UsersQuery`], [`UsersMutation`]).
//!
//! Both are thin: take the caller and the input, call one use case, map the
//! result. Rules, including who may do what, belong in the domain and the
//! use cases, never here.

mod dto;
mod graphql;
mod rest;

pub use dto::UserDto;
pub use graphql::{UsersMutation, UsersQuery};
pub use rest::router;
