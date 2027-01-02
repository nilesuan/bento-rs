//! Middleware that refuses requests for hosts that the server does not
//! answer for (`APP_ALLOWED_HOSTS`, ADR 0242).

use std::{iter, sync::Arc};

use axum::{
    extract::{Request, State},
    http::{StatusCode, header, uri::Authority},
    middleware::Next,
    response::{IntoResponse, Response},
};
use platform::hosts::{AllowedHost, RequestHost};

use crate::health;

/// Answers a request only for a host that is `allowed`. The probes answer
/// for any: a load balancer calls each instance by its address.
///
/// It reads what the request itself says, and never what a proxy may add,
/// such as `X-Forwarded-Host`, since anyone can send that. No answer repeats
/// the host. The log has one that is not allowed, for whoever left it out of
/// the list, at `DEBUG` alone: those who scan the internet ask every server
/// for hosts that it does not know, and would decide how much is logged.
pub async fn refuse_other_hosts(
    State(allowed): State<Arc<[AllowedHost]>>,
    request: Request,
    next: Next,
) -> Response {
    if health::is_probe(request.uri().path()) {
        return next.run(request).await;
    }
    match check(&allowed, &request) {
        Ok(()) => next.run(request).await,
        Err(refused) => {
            if let Refused::UnknownHost(host) = &refused {
                tracing::debug!(%host, "refused: APP_ALLOWED_HOSTS does not list this host");
            }
            refused.into_response()
        }
    }
}

/// Whether each host that `request` names is `allowed`.
///
/// It names one in its `Host` header, and its own address may name one too:
/// `GET http://api.example.com/v1 HTTP/1.1`. HTTP goes by the address then
/// (RFC 9112, section 3.2.2), and code that reads the header does not, so
/// both must be.
fn check(allowed: &[AllowedHost], request: &Request) -> Result<(), Refused> {
    let mut lines = request.headers().get_all(header::HOST).iter();
    let (Some(line), None) = (lines.next(), lines.next()) else {
        return Err(Refused::InvalidHost);
    };
    let header = line.to_str().map_err(|_| Refused::InvalidHost)?;
    let address = request.uri().authority().map(Authority::as_str);
    for named in iter::once(header).chain(address) {
        let host = RequestHost::parse(named).ok_or(Refused::InvalidHost)?;
        if !allowed.iter().any(|entry| entry.allows(&host)) {
            return Err(Refused::UnknownHost(host));
        }
    }
    Ok(())
}

/// Why a request is refused.
enum Refused {
    /// It has no `Host` header, or several, or one that holds something
    /// else: HTTP asks for a 400 (RFC 9112, section 3.2).
    InvalidHost,
    /// It is for this host, which is not allowed.
    UnknownHost(RequestHost),
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Self::InvalidHost => web::problem(
                StatusCode::BAD_REQUEST,
                "request.invalid_host",
                "the request must name one host, in one Host header, by a name or an address",
            ),
            Self::UnknownHost(_) => web::problem(
                StatusCode::MISDIRECTED_REQUEST,
                "request.unknown_host",
                "this server does not answer for the host that the request names",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::HeaderValue};

    use super::*;

    /// Bytes past ASCII are in no host, and are no text that could be looked
    /// for in the list. The program's tests send every other request.
    #[test]
    fn a_host_header_that_is_no_text_is_refused() {
        let allowed = [AllowedHost::parse("api.example.com").expect("a host")];
        let host = HeaderValue::from_bytes(b"api.example.com\xff").expect("a value");
        let request = Request::builder().header(header::HOST, host);
        let request = request.body(Body::empty()).expect("a request");

        let checked = check(&allowed, &request);

        assert!(matches!(checked, Err(Refused::InvalidHost)));
    }
}
