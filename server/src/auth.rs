use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use identity_application::Authenticate;
use kernel::{Actor, ErrorKind};
use web::ApiError;

/// Works out who is calling from the `Authorization: Bearer <access token>`
/// header and stores the [`Actor`] in the request, where
/// `web::CurrentActor` and the GraphQL handler find it.
///
/// A request without the header is anonymous. So is one whose token is
/// invalid or expired, instead of failing outright: public operations such
/// as signing in or refreshing must keep working when a client sends a
/// stale token. Such a request that ends in a 401 says why, in the
/// `WWW-Authenticate` header (RFC 6750).
pub async fn resolve_actor(
    State(authenticate): State<Authenticate>,
    mut request: Request,
    next: Next,
) -> Response {
    let mut token_refused = false;
    let actor = match request.headers().get(header::AUTHORIZATION) {
        None => Actor::Anonymous,
        Some(value) => match bearer_token(value) {
            None => {
                token_refused = true;
                Actor::Anonymous
            }
            Some(token) => match authenticate.execute(token).await {
                Ok(actor) => actor,
                Err(err) if err.kind() == ErrorKind::Internal => {
                    return ApiError(err).into_response();
                }
                Err(err) => {
                    tracing::debug!(
                        reason = err.code(),
                        "access token refused; caller is anonymous"
                    );
                    token_refused = true;
                    Actor::Anonymous
                }
            },
        },
    };
    request.extensions_mut().insert(actor);

    let mut response = next.run(request).await;
    if token_refused && response.status() == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(r#"Bearer error="invalid_token""#),
        );
    }
    response
}

/// The token in `Bearer <token>`. The scheme is case-insensitive (RFC 9110).
fn bearer_token(value: &HeaderValue) -> Option<&str> {
    let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bearer_tokens_only() {
        let token = |value| bearer_token(&HeaderValue::from_static(value)).map(str::to_owned);

        assert_eq!(token("Bearer abc.def").as_deref(), Some("abc.def"));
        assert_eq!(token("bearer  abc").as_deref(), Some("abc"));
        assert_eq!(token("Basic dXNlcjpwYXNz"), None);
        assert_eq!(token("Bearer "), None);
        assert_eq!(token("Bearer"), None);
    }
}
