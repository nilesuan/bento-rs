//! Identity transport adapters: REST routes ([`router`]) and the identity
//! part of the GraphQL schema ([`IdentityMutation`]).

mod dto;
mod graphql;
mod rest;

pub use dto::{ResetPasswordRequest, SessionDto, SignInRequest, SignUpRequest};
pub use graphql::IdentityMutation;
pub use rest::router;
