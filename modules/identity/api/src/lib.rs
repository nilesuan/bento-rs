//! Identity transport adapters: REST routes ([`router`]), with OAuth's
//! token endpoint, and the identity part of the GraphQL schema
//! ([`IdentityQuery`], [`IdentityMutation`]).

mod dto;
mod graphql;
mod oauth;
mod rest;

pub use dto::{ResetPasswordRequest, SessionDto, SignInRequest, SignUpRequest};
pub use graphql::{IdentityMutation, IdentityQuery};
pub use oauth::TOKEN_PATH;
pub use rest::router;
