//! Users transport adapters: REST routes ([`router`]) and the users part of
//! the GraphQL schema ([`UsersQuery`], [`UsersMutation`]).
//!
//! Both are thin: parse the input, call one use case, map the result. Rules
//! belong in the domain and the use cases, never here.

mod dto;
mod graphql;
mod rest;

pub use dto::{RegisterUserRequest, UserDto};
pub use graphql::{UsersMutation, UsersQuery};
pub use rest::router;
