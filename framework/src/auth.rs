use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use identity_application::Authenticate;
use kernel::{Actor, AppError, ErrorKind};
use platform::tenants::{Whom, working_for};
use web::ApiError;

use crate::{busy, tenants::for_the_deployment};

/// Where the caller's address comes from, for policies that test
/// `request:SourceIp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientIp {
    /// The TCP peer. Right when clients connect to the server directly;
    /// behind a proxy it is the proxy's address.
    Peer,
    /// The rightmost address in this header, the one a trusted reverse
    /// proxy added (`X-Forwarded-For`, `X-Real-IP`). Only trust a header
    /// that the proxy always sets: a client can send any header it likes.
    Header(HeaderName),
}

/// What [`resolve_actor`] needs.
#[derive(Clone)]
pub struct Auth {
    pub authenticate: Authenticate,
    pub client_ip: ClientIp,
}

/// Why a good token gave its caller no account, such as an identity
/// provider's without an email address: [`resolve_actor`] leaves it in the
/// request, and [`refuse_without_account`] answers with it.
#[derive(Clone)]
struct WithoutAccount(Arc<AppError>);

/// The code of `IdentityError::AccountNotAllowed`: an identity provider's
/// token without the claim that the settings ask for (ADR 0230).
const NOT_ALLOWED: &str = "identity.account_not_allowed";

/// Works out who is calling from the `Authorization: Bearer <access token>`
/// header, and from where, and stores the [`Actor`] in the request, where
/// `web::CurrentActor` and the GraphQL handler find it. Beside it, it stores
/// the `SessionId` of the user's session that the token belongs to, which
/// identity's own API looks for (ADR 0186).
///
/// A request without the header is anonymous. So is one whose token is
/// invalid or expired, instead of failing outright: public operations such
/// as signing in or refreshing must keep working when a client sends a
/// stale token. The response to such a request says why, in the
/// `WWW-Authenticate` header (RFC 6750): a 401, and any other answer too,
/// as RFC 9110 allows, since GraphQL answers 200 with an `UNAUTHENTICATED`
/// error and a client must still tell a refused token from none. Other
/// credentials, such as the HTTP Basic that the OAuth token endpoint reads,
/// are reported only on a 401, since that endpoint accepts them; and a 401
/// that asks for other credentials keeps its challenge.
///
/// A good token that cannot be given an account, such as an identity
/// provider's without an email address (`identity.email_required`, 403) or
/// without the claim that the settings ask for
/// (`identity.account_not_allowed`, 403), is refused with that error on
/// every route, by [`refuse_without_account`]:
/// until then the caller is anonymous, so that the limits on requests count
/// it by its address. An internal error ends the request here.
pub async fn resolve_actor(State(auth): State<Auth>, mut request: Request, next: Next) -> Response {
    let mut token_refused = false;
    let mut other_credentials = false;
    let mut without_account = None;
    let mut session = None;
    let actor = match request.headers().get(header::AUTHORIZATION) {
        None => Actor::anonymous(),
        Some(value) => match bearer_token(value) {
            None => {
                other_credentials = true;
                Actor::anonymous()
            }
            // Who calls is the deployment's to know, whichever tenant the
            // token then names.
            Some(token) => match for_the_deployment(auth.authenticate.execute(token)).await {
                Ok(caller) => {
                    session = caller.session;
                    caller.actor
                }
                Err(err) if err.kind() == ErrorKind::Unauthorized => {
                    tracing::debug!(
                        reason = err.code(),
                        "access token refused; caller is anonymous"
                    );
                    token_refused = true;
                    Actor::anonymous()
                }
                Err(err) if err.kind() == ErrorKind::Internal => {
                    let is_busy = web::is_busy(&err);
                    let mut response = ApiError(err).into_response();
                    if is_busy {
                        // It has not begun, whatever it was to do.
                        busy::ask_again_later(&mut response);
                    }
                    return response;
                }
                Err(err) => {
                    without_account = Some(WithoutAccount(Arc::new(err)));
                    Actor::anonymous()
                }
            },
        },
    };
    let actor = match source_ip(&auth.client_ip, &request) {
        Some(ip) => actor.with_source_ip(ip),
        None => actor,
    };
    let whom = Whom::from(actor.tenant());
    request.extensions_mut().insert(actor);
    if let Some(session) = session {
        request.extensions_mut().insert(session);
    }
    if let Some(without_account) = without_account {
        request.extensions_mut().insert(without_account);
    }

    // What the request reads and writes is its caller's tenant's, or the
    // deployment's: the one place where a request is given to either.
    let mut response = working_for(whom, next.run(request)).await;
    let asks_for_bearer = response
        .headers()
        .get(header::WWW_AUTHENTICATE)
        .is_none_or(|challenge| challenge.as_bytes().starts_with(b"Bearer"));
    let refused =
        token_refused || (other_credentials && response.status() == StatusCode::UNAUTHORIZED);
    if refused && asks_for_bearer {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(r#"Bearer error="invalid_token""#),
        );
    }
    response
}

/// Refuses, before its handler runs, a request whose good token gave its
/// caller no account, with the error that says why, such as
/// `identity.email_required` (403).
///
/// It runs on the routes alone, inside the limits on requests
/// (`rate_limits::limit_requests`), which so count these requests against
/// their address, and refuse those past its limit with 429: whoever may
/// sign up with an identity provider can get such a token. The look for
/// the account comes before the count, as for any caller, so no limit here
/// spares the database that. A token without the claim that the settings ask
/// for costs no such look, and the use case has logged it, once in a while
/// (ADR 0230): a line here for each would let whoever sends them fill the
/// log.
pub async fn refuse_without_account(request: Request, next: Next) -> Response {
    let Some(WithoutAccount(err)) = request.extensions().get::<WithoutAccount>() else {
        return next.run(request).await;
    };
    if err.code() != NOT_ALLOWED {
        tracing::info!(
            reason = err.code(),
            "no account for a good access token; request refused"
        );
    }
    ApiError(AppError::new(err.kind(), err.code(), err.message())).into_response()
}

/// The caller's address, if it is known.
fn source_ip(client_ip: &ClientIp, request: &Request) -> Option<IpAddr> {
    match client_ip {
        ClientIp::Peer => request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(peer)| peer.ip()),
        ClientIp::Header(name) => {
            let last = request.headers().get_all(name).iter().next_back()?;
            let ip = last
                .to_str()
                .ok()
                .and_then(|value| value.rsplit(',').next())
                .and_then(|entry| parse_address(entry.trim()));
            if ip.is_none() {
                // Not the value: it is whatever the client or proxy sent.
                tracing::warn!(
                    header = %name,
                    "the client address header holds no address; request:SourceIp is unset"
                );
            }
            ip
        }
    }
}

/// An address as proxies write it: `203.0.113.7`, `2001:db8::1`, or with a
/// port, `203.0.113.7:51234` or `[2001:db8::1]:51234`, or bracketed alone,
/// `[2001:db8::1]`.
fn parse_address(entry: &str) -> Option<IpAddr> {
    entry
        .parse::<IpAddr>()
        .ok()
        .or_else(|| entry.parse::<SocketAddr>().ok().map(|socket| socket.ip()))
        .or_else(|| {
            entry
                .strip_prefix('[')?
                .strip_suffix(']')?
                .parse::<std::net::Ipv6Addr>()
                .ok()
                .map(IpAddr::V6)
        })
}

/// The token in `Bearer <token>`. The scheme is case-insensitive (RFC 9110).
fn bearer_token(value: &HeaderValue) -> Option<&str> {
    let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

#[cfg(test)]
mod tests {
    use identity_domain::IdentityError;

    use super::*;

    #[test]
    fn the_refusal_that_is_logged_elsewhere_is_the_one_for_want_of_the_claim() {
        let err = AppError::from(IdentityError::AccountNotAllowed);

        assert_eq!(err.code(), NOT_ALLOWED);
    }

    #[test]
    fn reads_the_rightmost_address_of_the_proxy_header() {
        let forwarded = HeaderName::from_static("x-forwarded-for");
        let header = ClientIp::Header(forwarded.clone());
        let request = |values: &[&str]| {
            let mut request = Request::new(axum::body::Body::empty());
            for value in values {
                request
                    .headers_mut()
                    .append(forwarded.clone(), HeaderValue::from_str(value).unwrap());
            }
            request
        };

        let ip = |values: &[&str]| source_ip(&header, &request(values)).map(|ip| ip.to_string());
        assert_eq!(
            ip(&["198.51.100.1, 203.0.113.7"]).as_deref(),
            Some("203.0.113.7")
        );
        assert_eq!(
            ip(&["198.51.100.1", "2001:db8::1"]).as_deref(),
            Some("2001:db8::1")
        );
        assert_eq!(
            ip(&["198.51.100.1, 203.0.113.7:51234"]).as_deref(),
            Some("203.0.113.7")
        );
        assert_eq!(ip(&["[2001:db8::1]:51234"]).as_deref(), Some("2001:db8::1"));
        assert_eq!(ip(&["[2001:db8::1]"]).as_deref(), Some("2001:db8::1"));
        assert_eq!(ip(&["[203.0.113.7]"]), None);
        assert_eq!(ip(&["unknown"]), None);
        assert_eq!(ip(&[]), None);
        assert_eq!(source_ip(&ClientIp::Peer, &request(&["203.0.113.7"])), None);
    }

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
