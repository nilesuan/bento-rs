//! The caller, as `server` resolved it from the request's access token.

use std::convert::Infallible;

use axum::{extract::FromRequestParts, http::request::Parts};
use kernel::Actor;

/// The actor making the request: pass it to the use case and let the use
/// case decide what it may do.
///
/// `server` resolves the `Authorization: Bearer` token and stores the actor
/// in the request’s extensions. A missing or invalid token yields
/// [`Actor::anonymous`]; the handler still runs, and each use case decides
/// whether the anonymous caller may proceed.
#[derive(Debug, Clone)]
pub struct CurrentActor(pub Actor);

impl<S: Send + Sync> FromRequestParts<S> for CurrentActor {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<Actor>()
                .cloned()
                .unwrap_or_else(Actor::anonymous),
        ))
    }
}

/// The actor of a GraphQL operation. `server` adds it to each request's
/// data; without one the caller is anonymous.
pub fn graphql_actor<'a>(ctx: &'a async_graphql::Context<'_>) -> &'a Actor {
    static ANONYMOUS: Actor = Actor::anonymous();
    ctx.data_opt::<Actor>().unwrap_or(&ANONYMOUS)
}
