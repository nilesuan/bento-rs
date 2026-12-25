//! The OAuth 2.0 token endpoint, `POST /api/v1/auth/token`: a service
//! account's client id and secret for an access token, by the client
//! credentials grant (RFC 6749, section 4.4).
//!
//! It speaks OAuth, not this API's dialect: a form-encoded request, and a
//! response with OAuth's field names and errors (section 5), which OAuth
//! client libraries expect, a refusal past the limit on attempts and an
//! internal failure included. Only a server that keeps its own accounts
//! has it; behind an identity provider it answers
//! `identity.provider_managed`, as the other `/api/v1/auth` routes do.

use std::time::Duration;

use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use identity_application::IdentityUseCases;
use kernel::{AppError, ErrorKind};
use serde::{Deserialize, Serialize};
use utoipa::{
    ToSchema,
    openapi::{
        ComponentsBuilder, OpenApi, OpenApiBuilder, SecurityRequirement,
        security::{
            ClientCredentials, Flow, HttpAuthScheme, HttpBuilder, OAuth2, Scopes, SecurityScheme,
        },
    },
};
use web::{ApiError, Bytes, CurrentActor, Json, log_if_internal, retry_after_secs};

/// Where the token endpoint is.
pub const TOKEN_PATH: &str = "/api/v1/auth/token";

/// The form a client posts. Not `Debug`: it holds the secret.
#[derive(Default, Deserialize, ToSchema)]
struct TokenForm {
    /// `client_credentials`, the only grant there is.
    // Required in the document, since a form without it is refused, but
    // optional here, so that such a form gets OAuth's `invalid_request`
    // rather than a parse error.
    #[schema(value_type = String, required = true)]
    grant_type: Option<String>,
    /// The service account's client id, unless HTTP Basic sends it.
    client_id: Option<String>,
    /// One of its client secrets, unless HTTP Basic sends it.
    client_secret: Option<String>,
    /// Leave it out: a token carries no scope, and policies decide what it
    /// may do, so a `scope` is refused with `invalid_scope`.
    scope: Option<String>,
}

/// A successful response (section 5.1). Not `Debug`: it holds the token.
#[derive(Serialize, ToSchema)]
struct TokenResponse {
    /// Send it with every request: `Authorization: Bearer <access_token>`.
    access_token: String,
    /// Always `Bearer`.
    token_type: &'static str,
    /// Seconds until the access token expires.
    expires_in: i64,
}

/// An error, as the token endpoint reports one (section 5.2).
#[derive(Debug)]
struct OAuthError {
    status: StatusCode,
    error: &'static str,
    description: &'static str,
}

impl OAuthError {
    fn invalid_request(description: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            error: "invalid_request",
            description,
        }
    }

    /// The client could not be authenticated: unknown id, wrong, expired or
    /// revoked secret, or no credentials at all. Which one is not said.
    fn invalid_client() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            error: "invalid_client",
            description: "the client id or the client secret is wrong, or the secret has \
                          expired or was revoked",
        }
    }

    /// Something failed that the client cannot fix, such as a store or the
    /// counts of attempts not answering. RFC 6749 defines `server_error`
    /// for the authorization endpoint only (section 4.1.2.1), as it does
    /// `temporarily_unavailable`: this endpoint answers with it so that
    /// every answer keeps OAuth's form. The cause is logged, never sent.
    fn server_error() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: "server_error",
            description: "internal error",
        }
    }
}

/// An error, in OAuth's form (section 5.2).
#[derive(Serialize, ToSchema)]
#[schema(as = TokenError)]
struct ErrorBody {
    /// OAuth's code: `invalid_request`, `invalid_client`,
    /// `unsupported_grant_type`, `invalid_scope`, `temporarily_unavailable`
    /// or `server_error`.
    error: &'static str,
    /// What went wrong, for a person to read.
    error_description: &'static str,
}

/// What the token endpoint asks for credentials with: HTTP Basic's, for the
/// realm that is named after the program.
#[derive(Debug, Clone)]
pub(crate) struct Challenge(HeaderValue);

impl Challenge {
    /// Of `program`, without the characters that a realm between quotes, or
    /// a header, cannot hold.
    pub(crate) fn new(program: &str) -> Self {
        let realm: String = program
            .chars()
            .filter(|c| matches!(c, ' '..='~') && !matches!(c, '"' | '\\'))
            .collect();
        let challenge = format!(r#"Basic realm="{realm}""#);
        Self(HeaderValue::from_str(&challenge).expect("visible ASCII is a header's value"))
    }
}

impl OAuthError {
    fn into_response(self, challenge: &Challenge) -> Response {
        let body = ErrorBody {
            error: self.error,
            error_description: self.description,
        };
        let mut response = (
            self.status,
            [(header::CACHE_CONTROL, "no-store")],
            Json(body),
        )
            .into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, challenge.0.clone());
        }
        response
    }
}

/// The caller has asked for too many tokens from its address (ADR 0038).
/// RFC 6749 names no error for it at the token endpoint: this is the
/// status that HTTP clients wait and retry on, 429 with `Retry-After`,
/// and `temporarily_unavailable`, the code OAuth gives a server that
/// cannot handle a request for now (section 4.1.2.1).
fn too_many_attempts(wait: Option<Duration>) -> Response {
    let body = ErrorBody {
        error: "temporarily_unavailable",
        error_description: "too many token requests from this address: wait as long as \
                            Retry-After says, then try again",
    };
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response();
    if let Some(wait) = wait {
        response.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from(retry_after_secs(wait)),
        );
    }
    response
}

/// The OAuth schemes, for the OpenAPI document: OAuth 2.0's client
/// credentials grant at [`TOKEN_PATH`], whose token any route takes, and
/// HTTP Basic, which the token endpoint reads the credentials from.
pub(crate) fn schemes() -> OpenApi {
    OpenApiBuilder::new()
        .components(Some(
            ComponentsBuilder::new()
                .security_scheme(
                    "oauth2",
                    SecurityScheme::OAuth2(OAuth2::with_description(
                        [Flow::ClientCredentials(ClientCredentials::new(
                            TOKEN_PATH,
                            Scopes::new(),
                        ))],
                        "A service account's client id and secret, exchanged for an access \
                         token. A token carries no scope: policies decide what it may do.",
                    )),
                )
                .security_scheme(
                    "basic",
                    SecurityScheme::Http(
                        HttpBuilder::new()
                            .scheme(HttpAuthScheme::Basic)
                            .description(Some(
                                "The client id and secret, at the token endpoint only.",
                            ))
                            .build(),
                    ),
                )
                .build(),
        ))
        .security(Some([SecurityRequirement::new(
            "oauth2",
            Vec::<String>::new(),
        )]))
        .build()
}

/// Exchanges a service account's client id and secret for an access token.
///
/// OAuth 2.0's client credentials grant (RFC 6749, section 4.4), in OAuth's
/// form rather than this API's: a form-encoded request, the credentials in
/// it or in HTTP Basic, and OAuth's field names and errors, each with
/// `Cache-Control: no-store`. It counts its attempts per address, and past
/// its limit answers 429 with `Retry-After`. What answers before OAuth
/// does, or instead of it, answers as every other route does, with a
/// problem: behind an identity provider, 404 `identity.provider_managed`;
/// a body over the limit, 413; a request out of time, 503.
#[utoipa::path(
    post,
    path = "/api/v1/auth/token",
    tag = "identity",
    request_body(
        content = TokenForm,
        content_type = "application/x-www-form-urlencoded",
        description = "The grant, and the credentials unless HTTP Basic sends them."
    ),
    security((), ("basic" = [])),
    responses(
        (status = OK, description = "An access token.", body = TokenResponse),
        (status = BAD_REQUEST, description = "The request is not a client credentials grant: `invalid_request` or `unsupported_grant_type`; or it sends a `scope`, which tokens here do not have: `invalid_scope`.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "`invalid_client`: the client id or the secret is wrong, or the secret has expired or was revoked. `WWW-Authenticate` names Basic.", body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "`temporarily_unavailable`: too many token requests from this address, or, where the server limits requests to every route, too many requests from the caller. `Retry-After` says how long to wait.", body = ErrorBody),
        (status = INTERNAL_SERVER_ERROR, description = "`server_error`: something failed that the client cannot fix.", body = ErrorBody),
        (status = NOT_FOUND, description = "`identity.provider_managed`, as a problem: an identity provider keeps the accounts, and this server has no service accounts.", body = web::Problem, content_type = "application/problem+json"),
        (status = PAYLOAD_TOO_LARGE, description = "`request.too_large`, as a problem: the body is over the limit that every route but the upload has.", body = web::Problem, content_type = "application/problem+json"),
        (status = SERVICE_UNAVAILABLE, description = "`request.timeout`, as a problem: the request ran out of time (`APP_REQUEST_TIMEOUT_SECS`).", body = web::Problem, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn token(
    State(use_cases): State<IdentityUseCases>,
    State(challenge): State<Challenge>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Bytes(body): Bytes,
) -> Response {
    let service_accounts = match use_cases.service_accounts() {
        Ok(service_accounts) => service_accounts,
        Err(err) => return ApiError(err).into_response(),
    };
    let (client_id, client_secret) = match credentials(&headers, &body) {
        Ok(credentials) => credentials,
        Err(err) => return err.into_response(&challenge),
    };
    match service_accounts
        .issue_service_token
        .execute(&actor, &client_id, &client_secret)
        .await
    {
        Ok(token) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(TokenResponse {
                access_token: token.access_token,
                token_type: "Bearer",
                expires_in: token.expires_in_secs,
            }),
        )
            .into_response(),
        Err(err) => refusal(err, &challenge),
    }
}

/// What a token request that failed gets, in OAuth's form: the client's
/// credentials refused, too many attempts from its address, or an internal
/// failure, logged here as every internal error is, with its cause. The
/// use case returns nothing else; anything new needs its OAuth answer here.
fn refusal(err: AppError, challenge: &Challenge) -> Response {
    match err.code() {
        "identity.invalid_client" => OAuthError::invalid_client().into_response(challenge),
        "identity.too_many_attempts" => too_many_attempts(err.retry_after()),
        _ if err.kind() == ErrorKind::Internal => {
            log_if_internal(&err);
            OAuthError::server_error().into_response(challenge)
        }
        _ => ApiError(err).into_response(),
    }
}

/// The client id and secret of the request, read as RFC 6749 lets a client
/// send them: in an HTTP Basic `Authorization` header (section 2.3.1), or in
/// the form, but not both.
fn credentials(headers: &HeaderMap, body: &[u8]) -> Result<(String, String), OAuthError> {
    let form_encoded = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| {
            media
                .trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        });
    if !form_encoded {
        return Err(OAuthError::invalid_request(
            "send the request as application/x-www-form-urlencoded",
        ));
    }
    // A repeated parameter is an error (section 3.2), and so is one the
    // form cannot hold.
    let form: TokenForm = serde_urlencoded::from_bytes(body).map_err(|_| {
        OAuthError::invalid_request("the form is malformed, or repeats a parameter")
    })?;
    // A parameter sent without a value counts as left out (section 3.1).
    let given = |value: Option<String>| value.filter(|value| !value.is_empty());
    match given(form.grant_type).as_deref() {
        Some("client_credentials") => {}
        Some(_) => {
            return Err(OAuthError {
                status: StatusCode::BAD_REQUEST,
                error: "unsupported_grant_type",
                description: "this endpoint grants client_credentials only",
            });
        }
        None => return Err(OAuthError::invalid_request("grant_type is missing")),
    }
    if given(form.scope).is_some() {
        return Err(OAuthError {
            status: StatusCode::BAD_REQUEST,
            error: "invalid_scope",
            description: "tokens here have no scopes: what a service account may do is \
                          decided by its policies",
        });
    }
    let (form_id, form_secret) = (given(form.client_id), given(form.client_secret));
    match basic_credentials(headers)? {
        Some((id, secret)) => {
            if form_secret.is_some() {
                return Err(OAuthError::invalid_request(
                    "send the client secret one way: in the Authorization header or the form",
                ));
            }
            if form_id.is_some_and(|form_id| form_id != id) {
                return Err(OAuthError::invalid_request(
                    "client_id differs from the client id in the Authorization header",
                ));
            }
            Ok((id, secret))
        }
        None => match (form_id, form_secret) {
            (Some(id), Some(secret)) => Ok((id, secret)),
            _ => Err(OAuthError::invalid_client()),
        },
    }
}

/// The client id and secret in an `Authorization: Basic` header, if the
/// request has one.
///
/// RFC 6749 form-encodes both before they are joined and encoded in base64.
/// Here client ids are UUIDs and secrets URL-safe base64, which form
/// encoding leaves as they are, so there is nothing to decode: a value that
/// would need decoding matches nothing anyway.
fn basic_credentials(headers: &HeaderMap) -> Result<Option<(String, String)>, OAuthError> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Ok(None);
    };
    let decoded = value
        .to_str()
        .ok()
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        .and_then(|(_, encoded)| STANDARD.decode(encoded.trim()).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(OAuthError::invalid_client)?;
    let (id, secret) = decoded
        .split_once(':')
        .ok_or_else(OAuthError::invalid_client)?;
    Ok(Some((id.to_owned(), secret.to_owned())))
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use serde_json::{Value, json};

    use super::*;

    /// What a program called `my-api` answers a token request with that
    /// failed with `err`.
    fn refused(err: AppError) -> Response {
        refusal(err, &Challenge::new("my-api"))
    }

    /// The status, headers and JSON body of `response`.
    async fn read(response: Response) -> (StatusCode, HeaderMap, Value) {
        let (parts, body) = response.into_parts();
        let body = to_bytes(body, usize::MAX).await.expect("a body");
        let body = serde_json::from_slice(&body).expect("JSON");
        (parts.status, parts.headers, body)
    }

    /// As when the attempts cannot be counted: `IssueServiceToken` then
    /// fails with an internal error (its test
    /// `no_token_is_issued_while_attempts_cannot_be_counted`).
    #[tokio::test]
    async fn an_internal_failure_is_a_server_error_in_oauths_form_without_its_cause() {
        let cause = "attempts: the cache server at 10.0.0.7 timed out";

        let (status, headers, body) = read(refused(AppError::internal(cause))).await;

        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert!(!headers.contains_key(header::WWW_AUTHENTICATE));
        assert_eq!(
            body,
            json!({ "error": "server_error", "error_description": "internal error" })
        );
    }

    #[tokio::test]
    async fn too_many_attempts_is_a_429_in_oauths_form_that_says_how_long_to_wait() {
        let err = AppError::too_many_requests(
            "identity.too_many_attempts",
            "too many attempts",
            Duration::from_millis(1_500),
        );

        let (status, headers, body) = read(refused(err)).await;

        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(headers[header::RETRY_AFTER], "2");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body["error"], "temporarily_unavailable");
        assert!(
            body.get("code").is_none(),
            "OAuth's form, not problem details"
        );
    }

    #[tokio::test]
    async fn refused_credentials_are_an_invalid_client_that_asks_for_basic() {
        let err = AppError::unauthorized("identity.invalid_client", "no such client");

        let (status, headers, body) = read(refused(err)).await;

        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(headers[header::WWW_AUTHENTICATE], r#"Basic realm="my-api""#);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body["error"], "invalid_client");
    }

    #[test]
    fn a_name_that_a_realm_cannot_hold_whole_loses_what_it_cannot() {
        for (program, realm) in [
            ("my api 2.0", "my api 2.0"),
            (r#"a"b\c"#, "abc"),
            ("caf\u{e9}\r\nX-Injected: 1", "cafX-Injected: 1"),
            ("", ""),
        ] {
            let Challenge(value) = Challenge::new(program);
            assert_eq!(value, format!(r#"Basic realm="{realm}""#), "{program:?}");
        }
    }

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(name.clone(), HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    const FORM: (header::HeaderName, &str) =
        (header::CONTENT_TYPE, "application/x-www-form-urlencoded");

    fn basic(id: &str, secret: &str) -> (header::HeaderName, String) {
        (
            header::AUTHORIZATION,
            format!("Basic {}", STANDARD.encode(format!("{id}:{secret}"))),
        )
    }

    #[test]
    fn reads_the_credentials_from_basic_auth_or_the_form() {
        let (name, value) = basic("an-id", "a-secret");
        let with_basic = headers(&[FORM, (name, &value)]);
        let read = |headers: &HeaderMap, body: &str| credentials(headers, body.as_bytes());

        let expected = ("an-id".to_owned(), "a-secret".to_owned());
        assert_eq!(
            read(&with_basic, "grant_type=client_credentials").unwrap(),
            expected
        );
        assert_eq!(
            read(
                &with_basic,
                "grant_type=client_credentials&client_id=an-id&scope="
            )
            .unwrap(),
            expected,
            "the id may be in the form too, and an empty parameter counts as left out"
        );
        assert_eq!(
            read(
                &headers(&[FORM]),
                "grant_type=client_credentials&client_id=an-id&client_secret=a-secret"
            )
            .unwrap(),
            expected
        );
        let charset = headers(&[(
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded; charset=UTF-8",
        )]);
        assert!(
            read(
                &charset,
                "grant_type=client_credentials&client_id=a&client_secret=b"
            )
            .is_ok()
        );
    }

    #[test]
    fn refuses_what_oauth_refuses() {
        let (name, value) = basic("an-id", "a-secret");
        let with_basic = headers(&[FORM, (name, &value)]);
        let form = headers(&[FORM]);
        let error = |headers: &HeaderMap, body: &str| {
            credentials(headers, body.as_bytes()).unwrap_err().error
        };

        for (headers, body, expected) in [
            (
                &headers(&[]),
                "grant_type=client_credentials",
                "invalid_request",
            ),
            (&form, "", "invalid_request"),
            (&form, "grant_type=password", "unsupported_grant_type"),
            (
                &form,
                "grant_type=client_credentials&grant_type=client_credentials",
                "invalid_request",
            ),
            (
                &with_basic,
                "grant_type=client_credentials&scope=orders",
                "invalid_scope",
            ),
            (
                &with_basic,
                "grant_type=client_credentials&client_secret=a-secret",
                "invalid_request",
            ),
            (
                &with_basic,
                "grant_type=client_credentials&client_id=another-id",
                "invalid_request",
            ),
            (&form, "grant_type=client_credentials", "invalid_client"),
            (
                &form,
                "grant_type=client_credentials&client_id=an-id",
                "invalid_client",
            ),
            (
                &headers(&[FORM, (header::AUTHORIZATION, "Bearer a-token")]),
                "grant_type=client_credentials",
                "invalid_client",
            ),
            (
                &headers(&[FORM, (header::AUTHORIZATION, "Basic not base64!")]),
                "grant_type=client_credentials",
                "invalid_client",
            ),
        ] {
            assert_eq!(error(headers, body), expected, "{body}");
        }
    }
}
