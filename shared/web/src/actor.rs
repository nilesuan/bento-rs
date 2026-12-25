//! The caller, as `framework` resolved it from the request's access token.

use std::convert::Infallible;

use axum::{extract::FromRequestParts, http::request::Parts};
use kernel::Actor;

use crate::ApiError;

/// The actor making the request: pass it to the use case and let the use
/// case decide what it may do.
///
/// `framework` resolves the `Authorization: Bearer` token and stores the actor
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

/// The actor making the request, which must be an authenticated user.
///
/// Like [`CurrentActor`], but it rejects a caller who is not a user before
/// the handler runs: an anonymous caller gets 401 and a service account 403,
/// as [`Actor::require_user`] decides. A handler that reads a large request
/// body takes this instead of [`CurrentActor`], so an unauthenticated upload
/// is refused before its body is read ([GHSA-cwx3-gmf8-v3hc]). The handler
/// and the use case still receive the full [`Actor`], and the use case still
/// authorizes the action.
///
/// [GHSA-cwx3-gmf8-v3hc]: https://github.com/nilesuan/bento-rs/security/advisories/GHSA-cwx3-gmf8-v3hc
#[derive(Debug, Clone)]
pub struct CurrentUser(pub Actor);

impl<S: Send + Sync> FromRequestParts<S> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let actor = parts
            .extensions
            .get::<Actor>()
            .cloned()
            .unwrap_or_else(Actor::anonymous);
        actor.require_user()?;
        Ok(Self(actor))
    }
}

/// The actor of a GraphQL operation. `framework` adds it to each request's
/// data; without one the caller is anonymous.
pub fn graphql_actor<'a>(ctx: &'a async_graphql::Context<'_>) -> &'a Actor {
    static ANONYMOUS: Actor = Actor::anonymous();
    ctx.data_opt::<Actor>().unwrap_or(&ANONYMOUS)
}

#[cfg(test)]
mod tests {
    use axum::{extract::FromRequestParts, http::Request};
    use kernel::{Actor, AppError};
    use uuid::Uuid;

    use super::CurrentUser;

    /// Runs the `CurrentUser` extractor against a request carrying `actor`
    /// in its extensions (none means no actor was resolved), returning the
    /// extracted actor or the rejection's error.
    async fn current_user(actor: Option<Actor>) -> Result<Actor, AppError> {
        let mut request = Request::builder().body(()).expect("a request to build");
        if let Some(actor) = actor {
            request.extensions_mut().insert(actor);
        }
        let (mut parts, ()) = request.into_parts();
        CurrentUser::from_request_parts(&mut parts, &())
            .await
            .map(|CurrentUser(actor)| actor)
            .map_err(|rejection| rejection.0)
    }

    #[tokio::test]
    async fn a_user_passes_and_a_non_user_is_refused_before_the_handler() {
        let id = Uuid::now_v7();
        assert!(
            current_user(Some(Actor::user(id)))
                .await
                .expect("a user to pass")
                .is(id)
        );

        // No resolved actor means an anonymous caller: 401, not the handler.
        let anonymous = current_user(None).await.expect_err("anonymous refused");
        assert_eq!(anonymous.code(), "authentication.required");

        let service = current_user(Some(Actor::service_account(Uuid::now_v7())))
            .await
            .expect_err("a service account refused");
        assert_eq!(service.code(), "authorization.denied");
    }
}
