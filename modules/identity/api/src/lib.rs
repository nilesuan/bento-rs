//! Identity transport adapters: REST routes ([`router`]), with OAuth's
//! token endpoint, the page where a person lets an app into their account
//! ([`oauth_router`]), and the identity part of the GraphQL schema
//! ([`IdentityQuery`], [`IdentityMutation`]).

mod authorize;
mod dto;
mod graphql;
mod metadata;
mod oauth;
mod page;
mod rest;

pub use dto::{ResetPasswordRequest, SessionDto, SignInRequest, SignUpRequest};
pub use graphql::{IdentityMutation, IdentityQuery};
pub use metadata::METADATA_PATH;
pub use oauth::TOKEN_PATH;
pub use page::AUTHORIZE_PATH;
pub use rest::{oauth_router, router};
