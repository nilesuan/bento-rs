//! What an app reads to learn how people let it in (RFC 8414): where the
//! page is, where it exchanges its code, and what both take (ADR 0165).
//!
//! It is OAuth's own document, at OAuth's own address, so it is not in this
//! API's OpenAPI document.

use axum::extract::State;
use identity_application::IdentityUseCases;
use serde::Serialize;
use web::{ApiResult, Json};

use crate::{oauth::TOKEN_PATH, page::AUTHORIZE_PATH};

/// Where the document is: the address that OAuth gives it on a server whose
/// issuer has no path.
pub const METADATA_PATH: &str = "/.well-known/oauth-authorization-server";

/// The document, by OAuth's names. Nothing in it is a secret.
///
/// It names no scopes, since tokens here have none: an app that found some
/// would ask for them.
#[derive(Serialize)]
pub(crate) struct ServerMetadata {
    /// This server's name, and its address, without a path
    /// (`APP_PUBLIC_URL`).
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    response_types_supported: [&'static str; 1],
    response_modes_supported: [&'static str; 1],
    grant_types_supported: [&'static str; 3],
    /// PKCE, always.
    code_challenge_methods_supported: [&'static str; 1],
    /// `none` for apps, the others for service accounts.
    token_endpoint_auth_methods_supported: [&'static str; 3],
    /// An app is known by the address of the document that describes it, so
    /// none registers first.
    client_id_metadata_document_supported: bool,
    /// Each answer to an app names this server, as `iss` (RFC 9207).
    authorization_response_iss_parameter_supported: bool,
}

impl ServerMetadata {
    fn of(issuer: &str) -> Self {
        Self {
            issuer: issuer.to_owned(),
            authorization_endpoint: format!("{issuer}{AUTHORIZE_PATH}"),
            token_endpoint: format!("{issuer}{TOKEN_PATH}"),
            response_types_supported: ["code"],
            response_modes_supported: ["query"],
            grant_types_supported: ["authorization_code", "refresh_token", "client_credentials"],
            code_challenge_methods_supported: ["S256"],
            token_endpoint_auth_methods_supported: [
                "none",
                "client_secret_basic",
                "client_secret_post",
            ],
            client_id_metadata_document_supported: true,
            authorization_response_iss_parameter_supported: true,
        }
    }
}

/// `GET /.well-known/oauth-authorization-server`. A server that lets no app
/// in has none: 404 `identity.connected_apps_off`, `identity.provider_managed`
/// behind an identity provider, or `feature.unavailable` while the feature is
/// on for nobody.
pub(crate) async fn metadata(
    State(use_cases): State<IdentityUseCases>,
) -> ApiResult<Json<ServerMetadata>> {
    let describe = &use_cases.app_sign_in()?.describe_app_sign_in;
    let issuer = describe.execute().await?;
    Ok(Json(ServerMetadata::of(issuer)))
}
