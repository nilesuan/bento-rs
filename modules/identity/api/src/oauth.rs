//! The OAuth token endpoint, `POST /api/v1/auth/token`, which gives an
//! access token in exchange for:
//!
//! - a service account's client id and secret, by the client credentials
//!   grant (RFC 6749, section 4.4);
//! - the code that an app got as a person let it into their account, by the
//!   authorization code grant with PKCE (OAuth 2.1, section 4.1.3), and
//!   then the refresh token that came with its last access token, by the
//!   refresh token grant (section 4.3). Only where the settings let apps in
//!   (ADR 0165).
//!
//! It speaks OAuth, not this API's dialect: a form-encoded request, and a
//! response with OAuth's field names and errors (RFC 6749, section 5),
//! which OAuth client libraries expect, a refusal past the limit on
//! attempts and an internal failure included. Only a server that keeps its
//! own accounts has it; behind an identity provider it answers
//! `identity.provider_managed`, as the other `/api/v1/auth` routes do.

use std::time::Duration;

use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use identity_application::{
    AppCodeInput, AppRefreshInput, AppTokens, IdentityUseCases, ServiceToken,
};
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
use web::{ApiError, Bytes, CurrentActor, Json, is_busy, log_if_internal, retry_after_secs};

/// Where the token endpoint is.
pub const TOKEN_PATH: &str = "/api/v1/auth/token";

/// The form a client posts. Not `Debug`: it holds secrets.
#[derive(Default, Deserialize, ToSchema)]
struct TokenForm {
    /// `client_credentials` for a service account. Where the server lets
    /// apps in, `authorization_code` or `refresh_token` for an app that a
    /// person let into their account.
    // Required in the document, since a form without it is refused, but
    // optional here, so that such a form gets OAuth's `invalid_request`
    // rather than a parse error.
    #[schema(value_type = String, required = true)]
    grant_type: Option<String>,
    /// The service account's client id, unless HTTP Basic sends it, or the
    /// app's: the address of the document that describes it.
    client_id: Option<String>,
    /// One of the service account's client secrets, unless HTTP Basic sends
    /// it. An app has none.
    client_secret: Option<String>,
    /// For `authorization_code`: the code that the app got. It works once,
    /// within a minute.
    code: Option<String>,
    /// For `authorization_code`: the secret that the app made its
    /// `code_challenge` from (PKCE).
    code_verifier: Option<String>,
    /// For `authorization_code`, if the app says again where it got the
    /// code, as OAuth 2.0 had it.
    redirect_uri: Option<String>,
    /// For `refresh_token`: the one that came with the app's last access
    /// token. It works once, and one that comes back ends the connection.
    refresh_token: Option<String>,
    /// The one part of the API that the token is to be for, by its address
    /// (RFC 8707). Without it, a service account's token opens REST and
    /// GraphQL, and an app's what the person let the app into, which is all
    /// that an app may name.
    resource: Option<String>,
    /// Leave it out: a token carries no scope, and policies decide what it
    /// may do, so a `scope` is refused with `invalid_scope`.
    scope: Option<String>,
}

/// A successful response (section 5.1). Not `Debug`: it holds the tokens.
#[derive(Serialize, ToSchema)]
struct TokenResponse {
    /// Send it with every request: `Authorization: Bearer <access_token>`.
    access_token: String,
    /// Always `Bearer`.
    token_type: &'static str,
    /// Seconds until the access token expires.
    expires_in: i64,
    /// An app's only: exchange it, once, for the next tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
}

impl From<ServiceToken> for TokenResponse {
    fn from(token: ServiceToken) -> Self {
        Self {
            access_token: token.access_token,
            token_type: "Bearer",
            expires_in: token.expires_in_secs,
            refresh_token: None,
        }
    }
}

impl From<AppTokens> for TokenResponse {
    fn from(tokens: AppTokens) -> Self {
        Self {
            access_token: tokens.access_token,
            token_type: "Bearer",
            expires_in: tokens.expires_in_secs,
            refresh_token: Some(tokens.refresh_token),
        }
    }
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
        Self::bad_request("invalid_request", description)
    }

    fn bad_request(error: &'static str, description: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            error,
            description,
        }
    }

    /// `apps` is whether the server lets any in, and so has their grants.
    fn unsupported_grant_type(apps: bool) -> Self {
        let description = if apps {
            "this endpoint grants client_credentials, authorization_code and refresh_token only"
        } else {
            "this endpoint grants client_credentials only"
        };
        Self::bad_request("unsupported_grant_type", description)
    }

    /// Letting apps in is off for the person, for now. Not `invalid_grant`,
    /// which has apps throw away what they showed: that still works once the
    /// feature is on again, and it counts as off too whenever nobody can
    /// tell, such as while the database restarts.
    fn apps_are_off() -> Self {
        Self::bad_request(
            "unsupported_grant_type",
            "this server gives apps no tokens at the moment: keep the one that you have, and try \
             again later",
        )
    }

    /// The app's code, or its refresh token, gets it nothing: it has to ask
    /// the person again. Why is not said.
    fn invalid_grant() -> Self {
        Self::bad_request(
            "invalid_grant",
            "the code or the refresh token is invalid, has expired, was already used, or is not \
             this app's",
        )
    }

    /// RFC 8707's, section 2.
    fn invalid_target() -> Self {
        Self::bad_request(
            "invalid_target",
            "resource names nothing that this server gives this client a token for",
        )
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

    /// The app may not be connected: whoever runs the server has not named
    /// its host, or no longer does.
    fn app_not_allowed() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            error: "invalid_client",
            description: "this server lets in no app from the host of this client_id",
        }
    }

    /// An app came with a secret, or an `Authorization` header. It has
    /// neither here: what it shows is its code, with PKCE, or its refresh
    /// token.
    fn app_with_a_secret() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            error: "invalid_client",
            description: "an app sends its client_id in the form, with no client_secret and no \
                          Authorization header",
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

    /// The server has too much to do for now. As for [`too_many_attempts`],
    /// RFC 6749 names no error for it here. It says nothing of when to try
    /// again: a code or a refresh token may be used up.
    fn server_busy() -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            error: "temporarily_unavailable",
            description: "the server cannot finish the request for now; what it wrote before it \
                          gave up may have been saved",
        }
    }
}

/// An error, in OAuth's form (section 5.2).
#[derive(Serialize, ToSchema)]
#[schema(as = TokenError)]
struct ErrorBody {
    /// OAuth's code: `invalid_request`, `invalid_client`, `invalid_grant`,
    /// `unsupported_grant_type`, `invalid_scope`, `invalid_target`,
    /// `temporarily_unavailable` or `server_error`.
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

/// Exchanges a client's proof for an access token, as OAuth has it.
///
/// A service account's id and secret, by the client credentials grant (RFC
/// 6749, section 4.4). Where the server lets apps in, an app's code, by the
/// authorization code grant with PKCE (OAuth 2.1, section 4.1.3), and then
/// its refresh token, by the refresh token grant (section 4.3): an app's
/// token opens the one part of the API that a person let it into, as them,
/// and no route of this document.
///
/// In OAuth's form rather than this API's: a form-encoded request, a service
/// account's credentials in it or in HTTP Basic, and OAuth's field names and
/// errors, each with `Cache-Control: no-store`. It counts service accounts'
/// attempts per address, and past their limit answers 429 with
/// `Retry-After`. What answers before OAuth does, or instead of it, answers
/// as every other route does, with a problem: behind an identity provider,
/// 404 `identity.provider_managed`; a body over the limit, 413; a request
/// out of time, 503 `request.timeout`.
#[utoipa::path(
    post,
    path = "/api/v1/auth/token",
    tag = "identity",
    request_body(
        content = TokenForm,
        content_type = "application/x-www-form-urlencoded",
        description = "The grant, and what it takes: a service account's credentials unless HTTP Basic sends them, or an app's client id with its code or its refresh token."
    ),
    security((), ("basic" = [])),
    responses(
        (status = OK, description = "An access token, and an app's next refresh token.", body = TokenResponse),
        (status = BAD_REQUEST, description = "The request lacks something or repeats it: `invalid_request`; asks for a grant that the server does not have, or, for an app, one that is off for now, so that it should keep its token and try again later: `unsupported_grant_type`; sends a `scope`, which tokens here do not have: `invalid_scope`; names a `resource` that the client gets no token for: `invalid_target`; or shows a code or a refresh token that gets nothing, so that the app has to ask the person again: `invalid_grant`.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "`invalid_client`: the client id or the secret is wrong, or the secret has expired or was revoked; or the server does not let the app in. `WWW-Authenticate` names Basic.", body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "`temporarily_unavailable`: too many token requests from this address, or, where the server limits requests to every route, too many requests from the caller. `Retry-After` says how long to wait.", body = ErrorBody),
        (status = INTERNAL_SERVER_ERROR, description = "`server_error`: something failed that the client cannot fix.", body = ErrorBody),
        (status = NOT_FOUND, description = "`identity.provider_managed`, as a problem: an identity provider keeps the accounts, and this server gives no tokens.", body = web::Problem, content_type = "application/problem+json"),
        (status = PAYLOAD_TOO_LARGE, description = "`request.too_large`, as a problem: the body is over the limit that every route but the upload has.", body = web::Problem, content_type = "application/problem+json"),
        (status = SERVICE_UNAVAILABLE, description = "`temporarily_unavailable`: a database is too busy for the request, or does not answer. Or, as a problem, `request.timeout`: the request ran out of time (`APP_REQUEST_TIMEOUT_SECS`); or `request.server_busy`: an access token sent along could not be checked for now. What it wrote before then may have been saved.", content((ErrorBody = "application/json"), (web::Problem = "application/problem+json"))),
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
    let apps = use_cases.app_sign_in();
    let grant = match Grant::read(&headers, &body, apps.is_ok()) {
        Ok(grant) => grant,
        Err(err) => return err.into_response(&challenge),
    };
    let token = match (grant, apps) {
        (Grant::ServiceAccount(client), _) => service_accounts
            .issue_service_token
            .execute(
                &actor,
                &client.id,
                &client.secret,
                client.resource.as_deref(),
            )
            .await
            .map(TokenResponse::from),
        (Grant::AppCode(input), Ok(apps)) => apps
            .exchange_app_code
            .execute(&input)
            .await
            .map(TokenResponse::from),
        (Grant::AppRefresh(input), Ok(apps)) => apps
            .refresh_app_session
            .execute(&input)
            .await
            .map(TokenResponse::from),
        // No app's grant is read where no app is let in.
        (Grant::AppCode(_) | Grant::AppRefresh(_), Err(err)) => Err(err),
    };
    match token {
        Ok(token) => ([(header::CACHE_CONTROL, "no-store")], Json(token)).into_response(),
        Err(err) => refusal(err, &challenge),
    }
}

/// What a token request that failed gets, in OAuth's form: what the client
/// showed refused, too many attempts from its address, or an internal
/// failure, logged here as every internal error is, with its cause. The use
/// cases return nothing else; anything new needs its OAuth answer here.
fn refusal(err: AppError, challenge: &Challenge) -> Response {
    let refused = match err.code() {
        "identity.invalid_client" => OAuthError::invalid_client(),
        "identity.app_not_allowed" => OAuthError::app_not_allowed(),
        "identity.invalid_grant" => OAuthError::invalid_grant(),
        "identity.invalid_target" => OAuthError::invalid_target(),
        "feature.unavailable" => OAuthError::apps_are_off(),
        "identity.too_many_attempts" => return too_many_attempts(err.retry_after()),
        _ if err.kind() == ErrorKind::Internal => {
            log_if_internal(&err);
            if is_busy(&err) {
                OAuthError::server_busy()
            } else {
                OAuthError::server_error()
            }
        }
        _ => return ApiError(err).into_response(),
    };
    refused.into_response(challenge)
}

/// What a client shows to get a token. Not `Debug`: it holds secrets.
enum Grant {
    ServiceAccount(ClientCredentialsInput),
    AppCode(AppCodeInput),
    AppRefresh(AppRefreshInput),
}

/// What a service account shows.
struct ClientCredentialsInput {
    id: String,
    secret: String,
    /// The one part of the API that it wants a token for, if it names one.
    resource: Option<String>,
}

impl Grant {
    /// The grant that a request asks for, if it is one that this server has,
    /// as it does the apps' only where it lets `apps` in, and if all that
    /// the grant takes is there.
    fn read(headers: &HeaderMap, body: &[u8], apps: bool) -> Result<Self, OAuthError> {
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
        let Some(grant_type) = given(form.grant_type.as_deref()) else {
            return Err(OAuthError::invalid_request("grant_type is missing"));
        };
        let read = match grant_type {
            "client_credentials" => Self::service_account,
            "authorization_code" if apps => Self::app_code,
            "refresh_token" if apps => Self::app_refresh,
            _ => return Err(OAuthError::unsupported_grant_type(apps)),
        };
        if given(form.scope.as_deref()).is_some() {
            return Err(OAuthError::bad_request(
                "invalid_scope",
                "tokens here have no scopes: policies decide what a service account may do, and \
                 what a person may do whose app calls",
            ));
        }
        read(headers, &form)
    }

    /// The client id and secret, as RFC 6749 lets a client send them: in an
    /// HTTP Basic `Authorization` header (section 2.3.1), or in the form, but
    /// not both.
    fn service_account(headers: &HeaderMap, form: &TokenForm) -> Result<Self, OAuthError> {
        let form_id = given(form.client_id.as_deref());
        let form_secret = given(form.client_secret.as_deref());
        let (id, secret) = match basic_credentials(headers)? {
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
                (id, secret)
            }
            None => match (form_id, form_secret) {
                (Some(id), Some(secret)) => (id.to_owned(), secret.to_owned()),
                _ => return Err(OAuthError::invalid_client()),
            },
        };
        Ok(Self::ServiceAccount(ClientCredentialsInput {
            id,
            secret,
            resource: owned(form.resource.as_deref()),
        }))
    }

    fn app_code(headers: &HeaderMap, form: &TokenForm) -> Result<Self, OAuthError> {
        Ok(Self::AppCode(AppCodeInput {
            client_id: app_id(headers, form)?,
            code: required(form.code.as_deref(), "code is missing")?,
            code_verifier: required(
                form.code_verifier.as_deref(),
                "code_verifier is missing: the app must use PKCE",
            )?,
            redirect_uri: owned(form.redirect_uri.as_deref()),
            resource: owned(form.resource.as_deref()),
        }))
    }

    fn app_refresh(headers: &HeaderMap, form: &TokenForm) -> Result<Self, OAuthError> {
        Ok(Self::AppRefresh(AppRefreshInput {
            client_id: app_id(headers, form)?,
            refresh_token: required(form.refresh_token.as_deref(), "refresh_token is missing")?,
            resource: owned(form.resource.as_deref()),
        }))
    }
}

/// The app's `client_id`, from the form: the only place, since a client that
/// has no secret names itself there (RFC 6749, section 3.2.1).
fn app_id(headers: &HeaderMap, form: &TokenForm) -> Result<String, OAuthError> {
    let secret = given(form.client_secret.as_deref());
    if secret.is_some() || headers.contains_key(header::AUTHORIZATION) {
        return Err(OAuthError::app_with_a_secret());
    }
    required(form.client_id.as_deref(), "client_id is missing")
}

/// The value of a parameter, unless it was left out: sent without a value, it
/// counts as left out (section 3.1).
fn given(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn owned(value: Option<&str>) -> Option<String> {
    given(value).map(str::to_owned)
}

/// As [`given`], of a parameter that the grant takes.
fn required(value: Option<&str>, missing: &'static str) -> Result<String, OAuthError> {
    owned(value).ok_or(OAuthError::invalid_request(missing))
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
    use std::sync::Arc;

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

    /// What tells each error for that of a busy server.
    struct Busy;

    impl web::TellsBusy for Busy {
        fn is_busy(&self, _: &AppError) -> bool {
            true
        }

        fn log(&self, _: &AppError) {}
    }

    /// A code may be used up, and a refresh token replaced: a client that
    /// sent either again at once could lose its session.
    #[tokio::test]
    async fn a_server_that_is_too_busy_says_so_in_oauths_form_and_not_when_to_come_again() {
        let refused = async { refused(AppError::internal("every connection is in use")) };

        let (status, headers, body) = read(web::telling_busy(Arc::new(Busy), refused).await).await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert!(!headers.contains_key(header::RETRY_AFTER));
        assert_eq!(body["error"], "temporarily_unavailable");
        let description = body["error_description"].as_str().unwrap();
        assert!(
            description.ends_with("may have been saved"),
            "{description}"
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

    #[tokio::test]
    async fn what_an_app_is_refused_for_has_its_own_code_in_oauths_form() {
        for (code, status, error) in [
            (
                "identity.invalid_grant",
                StatusCode::BAD_REQUEST,
                "invalid_grant",
            ),
            (
                "identity.invalid_target",
                StatusCode::BAD_REQUEST,
                "invalid_target",
            ),
            (
                "identity.app_not_allowed",
                StatusCode::UNAUTHORIZED,
                "invalid_client",
            ),
            // An app that kept its refresh token goes on with it later, so
            // nothing here may have it throw that away.
            (
                "feature.unavailable",
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
            ),
        ] {
            let err = AppError::unauthorized(code, "why, for the logs");

            let (answered, headers, body) = read(refused(err)).await;

            assert_eq!(answered, status, "{code}");
            assert_eq!(body["error"], error, "{code}");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store", "{code}");
            assert!(!body.to_string().contains("why, for the logs"), "{code}");
        }
    }

    #[test]
    fn only_an_app_gets_a_refresh_token() {
        let account = TokenResponse::from(ServiceToken {
            access_token: "an-access-token".to_owned(),
            expires_in_secs: 900,
        });
        let app = TokenResponse::from(AppTokens {
            access_token: "an-access-token".to_owned(),
            expires_in_secs: 900,
            refresh_token: "a-refresh-token".to_owned(),
        });

        let json = |response| serde_json::to_value::<TokenResponse>(response).unwrap();
        let mut expected = json!({
            "access_token": "an-access-token",
            "token_type": "Bearer",
            "expires_in": 900,
        });
        assert_eq!(json(account), expected);
        expected["refresh_token"] = json!("a-refresh-token");
        assert_eq!(json(app), expected);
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

    /// OAuth's code for what is wrong with a request, on a server that lets
    /// `apps` in or none.
    fn error(headers: &HeaderMap, body: &str, apps: bool) -> &'static str {
        match Grant::read(headers, body.as_bytes(), apps) {
            Ok(_) => panic!("nothing is wrong with {body}"),
            Err(err) => err.error,
        }
    }

    #[test]
    fn reads_the_credentials_from_basic_auth_or_the_form() {
        let (name, value) = basic("an-id", "a-secret");
        let with_basic = headers(&[FORM, (name, &value)]);
        let form = headers(&[FORM]);
        let charset = headers(&[(
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded; charset=UTF-8",
        )]);

        for (headers, body, resource) in [
            (&with_basic, "grant_type=client_credentials", None),
            // The id may be in the form too, and an empty parameter counts
            // as left out.
            (
                &with_basic,
                "grant_type=client_credentials&client_id=an-id&scope=&resource=",
                None,
            ),
            (
                &form,
                "grant_type=client_credentials&client_id=an-id&client_secret=a-secret",
                None,
            ),
            (
                &charset,
                "grant_type=client_credentials&client_id=an-id&client_secret=a-secret\
                 &resource=https%3A%2F%2Fapi.example.com%2Fmcp",
                Some("https://api.example.com/mcp"),
            ),
        ] {
            // The same whether the server lets apps in or not.
            for apps in [false, true] {
                let Ok(Grant::ServiceAccount(client)) = Grant::read(headers, body.as_bytes(), apps)
                else {
                    panic!("no service account's grant: {body}");
                };
                assert_eq!(client.id, "an-id", "{body}");
                assert_eq!(client.secret, "a-secret", "{body}");
                assert_eq!(client.resource.as_deref(), resource, "{body}");
            }
        }
    }

    #[test]
    fn refuses_what_oauth_refuses() {
        let (name, value) = basic("an-id", "a-secret");
        let with_basic = headers(&[FORM, (name, &value)]);
        let form = headers(&[FORM]);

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
            for apps in [false, true] {
                assert_eq!(error(headers, body, apps), expected, "{body}");
            }
        }
    }

    const APP: &str = "client_id=https%3A%2F%2Fclaude.ai%2Fclient";

    #[test]
    fn reads_what_an_app_shows_from_the_form() {
        let form = headers(&[FORM]);
        let read = |body: &str| Grant::read(&form, body.as_bytes(), true);

        let Ok(Grant::AppCode(code)) = read(&format!(
            "grant_type=authorization_code&{APP}&code=a-code&code_verifier=a-verifier\
             &redirect_uri=https%3A%2F%2Fclaude.ai%2Fcallback\
             &resource=https%3A%2F%2Fapi.example.com%2Fmcp"
        )) else {
            panic!("no code's grant");
        };
        assert_eq!(code.client_id, "https://claude.ai/client");
        assert_eq!(code.code, "a-code");
        assert_eq!(code.code_verifier, "a-verifier");
        assert_eq!(
            code.redirect_uri.as_deref(),
            Some("https://claude.ai/callback")
        );
        assert_eq!(
            code.resource.as_deref(),
            Some("https://api.example.com/mcp")
        );

        let Ok(Grant::AppRefresh(refresh)) = read(&format!(
            "grant_type=refresh_token&{APP}&refresh_token=a-token&resource="
        )) else {
            panic!("no refresh token's grant");
        };
        assert_eq!(refresh.client_id, "https://claude.ai/client");
        assert_eq!(refresh.refresh_token, "a-token");
        assert_eq!(refresh.resource, None);
    }

    #[test]
    fn refuses_an_apps_request_that_lacks_something_or_shows_a_secret() {
        let form = headers(&[FORM]);
        let (name, value) = basic("an-id", "a-secret");
        let with_basic = headers(&[FORM, (name, &value)]);
        let with_token = headers(&[FORM, (header::AUTHORIZATION, "Bearer a-token")]);
        let code = format!("grant_type=authorization_code&{APP}&code=a&code_verifier=b");
        let refresh = format!("grant_type=refresh_token&{APP}&refresh_token=a");

        for (headers, body, expected) in [
            (
                &form,
                format!("grant_type=authorization_code&{APP}&code_verifier=b"),
                "invalid_request",
            ),
            (
                &form,
                format!("grant_type=authorization_code&{APP}&code=a"),
                "invalid_request",
            ),
            (
                &form,
                format!("grant_type=authorization_code&{APP}&code=a&code_verifier="),
                "invalid_request",
            ),
            (
                &form,
                "grant_type=authorization_code&code=a&code_verifier=b".to_owned(),
                "invalid_request",
            ),
            (
                &form,
                format!("grant_type=refresh_token&{APP}"),
                "invalid_request",
            ),
            (
                &form,
                "grant_type=refresh_token&refresh_token=a".to_owned(),
                "invalid_request",
            ),
            (&form, format!("{code}&code=c"), "invalid_request"),
            (&form, format!("{code}&scope=orders"), "invalid_scope"),
            (&form, format!("{refresh}&scope=orders"), "invalid_scope"),
            (&form, format!("{code}&client_secret=c"), "invalid_client"),
            (
                &form,
                format!("{refresh}&client_secret=c"),
                "invalid_client",
            ),
            (&with_basic, code.clone(), "invalid_client"),
            (&with_basic, refresh.clone(), "invalid_client"),
            (&with_token, code.clone(), "invalid_client"),
            (&with_token, refresh.clone(), "invalid_client"),
        ] {
            assert_eq!(error(headers, &body, true), expected, "{body}");
        }
        for body in [code, refresh] {
            assert!(Grant::read(&form, body.as_bytes(), true).is_ok(), "{body}");
        }
    }

    #[test]
    fn a_server_that_lets_no_app_in_has_no_grant_for_one() {
        let form = headers(&[FORM]);

        for body in [
            format!("grant_type=authorization_code&{APP}&code=a&code_verifier=b"),
            format!("grant_type=refresh_token&{APP}&refresh_token=a"),
        ] {
            assert_eq!(error(&form, &body, false), "unsupported_grant_type");
        }
    }
}
