//! What the page where a person lets an app into their account calls, before
//! and after they answer: this server's own page ([`page`](crate::page)),
//! or one that a project builds (ADR 0165).
//!
//! Both routes take the query that the app opened the page with, OAuth's
//! authorization request, as it is, so they are REST only, as the token
//! endpoint is: GraphQL would have to spell out what the page only passes
//! on. Their answers are this API's, problem details included, since only a
//! page of the server's or the project's reads them, never the app.

use axum::{
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use identity_application::{AppRequest, ConnectAppInput, IdentityUseCases};
use serde::Deserialize;
use utoipa::IntoParams;
use web::{ApiResult, CurrentActor, Json, Query};

use crate::dto::{AppRequestDto, ConnectAppRequest, ReturnToAppDto};

/// What an app asks with, by OAuth's names (OAuth 2.1, section 4.1.1, and
/// RFC 8707): the query that it opened the page with. A parameter that comes
/// twice is refused; one that is not here is ignored, as OAuth has it.
///
/// Each is optional here, so that a request without one gets
/// `identity.invalid_app_request`, which says which.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct AppRequestQuery {
    /// `code`, the only answer that there is.
    #[param(required = true)]
    response_type: Option<String>,
    /// The app's address: that of the document that describes it.
    #[param(required = true)]
    client_id: Option<String>,
    /// Where the browser goes back to with the answer: one of those that the
    /// app's document lists.
    #[param(required = true)]
    redirect_uri: Option<String>,
    /// The SHA-256 of a secret that the app keeps, in base64url (PKCE).
    #[param(required = true)]
    code_challenge: Option<String>,
    /// `S256`, the only method taken.
    #[param(required = true)]
    code_challenge_method: Option<String>,
    /// The one part of the API that the app asks for, by its address.
    #[param(required = true)]
    resource: Option<String>,
    /// Goes back to the app with the answer, as it is.
    state: Option<String>,
    /// Leave it out: tokens here have no scopes.
    scope: Option<String>,
}

impl From<AppRequestQuery> for AppRequest {
    fn from(query: AppRequestQuery) -> Self {
        Self {
            response_type: query.response_type,
            client_id: query.client_id,
            redirect_uri: query.redirect_uri,
            code_challenge: query.code_challenge,
            code_challenge_method: query.code_challenge_method,
            resource: query.resource,
            state: query.state,
            scope: query.scope,
        }
    }
}

/// Which app asks a person for their account.
///
/// For the page that they answer on: this server's, `GET /oauth/authorize`,
/// or one of the project's. Send the query that the app opened the page
/// with, as it is. It reads the document at the app's address, so it counts
/// its attempts, and answers 429 `identity.too_many_attempts` with
/// `Retry-After` past its limit (ADR 0038).
///
/// Whatever is wrong with the request, keep the browser on the page, and say
/// so there: an app whose host the server does not let in gets 403
/// `identity.app_not_allowed`, a document that is no use 422
/// `identity.unreadable_app`, a part of the API that there is not 422
/// `identity.invalid_target`, and anything else 422
/// `identity.invalid_app_request`. Where no app is let in, 404
/// `identity.connected_apps_off`, and while the `identity:ConnectedApps`
/// feature is on for nobody, 404 `feature.unavailable`.
#[utoipa::path(
    get,
    path = "/api/v1/auth/authorize",
    tag = "identity",
    params(AppRequestQuery),
    responses((status = OK, description = "Who asks, for what, and where the browser goes next.", body = AppRequestDto, headers(("Cache-Control" = String, description = "`no-store`: it is for one request of the app's."))))
)]
pub(crate) async fn describe_app_request(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(query): Query<AppRequestQuery>,
) -> ApiResult<Response> {
    let request = use_cases
        .app_sign_in()?
        .describe_app_request
        .execute(&actor, &query.into())
        .await?;
    let request = Json(AppRequestDto::from(request));
    Ok(([(header::CACHE_CONTROL, "no-store")], request).into_response())
}

/// Lets an app into a person's account.
///
/// With their email and password, each time: an access token is not enough,
/// not even theirs. Send the query that the app opened the page with, as it
/// is, once they have said yes, and then send the browser to `returnUrl`:
/// the app exchanges the code in it at `POST /api/v1/auth/token`.
///
/// Its attempts count with those of signing in, and past a limit it answers
/// 429 `identity.too_many_attempts` with `Retry-After` (ADR 0038). A wrong
/// email or password gets 401 `identity.invalid_credentials`, and what is
/// wrong with the request the same as `GET`. The `identity:ConnectedApps`
/// feature must be on for the person: until then, 404 `feature.unavailable`.
/// Policies decide whether they may (`identity:ConnectApp`).
#[utoipa::path(
    post,
    path = "/api/v1/auth/authorize",
    tag = "identity",
    params(AppRequestQuery),
    responses((status = OK, description = "The app is let in. Send the browser on.", body = ReturnToAppDto, headers(("Cache-Control" = String, description = "`no-store`: the address holds the app's code."))))
)]
pub(crate) async fn connect_app(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(query): Query<AppRequestQuery>,
    Json(person): Json<ConnectAppRequest>,
) -> ApiResult<Response> {
    let input = ConnectAppInput {
        request: query.into(),
        email: person.email,
        password: person.password,
    };
    let back = use_cases
        .app_sign_in()?
        .connect_app
        .execute(&actor, &input)
        .await?;
    let back = Json(ReturnToAppDto::from(back));
    Ok(([(header::CACHE_CONTROL, "no-store")], back).into_response())
}
