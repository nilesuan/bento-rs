//! Access transport adapters: REST routes ([`router`]) and the access part
//! of the GraphQL schema ([`AccessQuery`], [`AccessMutation`]).

mod dto;
mod graphql;
mod rest;

pub use dto::{PolicyDto, PutPolicyRequest, PutRoleRequest, RoleDto};
pub use graphql::{AccessMutation, AccessQuery};
pub use rest::router;
