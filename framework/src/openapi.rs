//! The REST API's OpenAPI document, generated from every module's routes
//! and wire types (ADR 0078).
//!
//! Each module's `router` registers each route with its entry in the
//! document (`utoipa_axum::routes!`), so the routes [`App`](crate::App)
//! serves and the document cannot differ. `server/openapi.json` holds the
//! document, which `tests/api/openapi.rs` checks against the code:
//! `UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi` rewrites it.

use std::{num::NonZeroUsize, time::Duration};

use axum::{body::Bytes, http::header, response::IntoResponse};
use files_api::FileLimits;
use platform::telemetry::Service;
use utoipa::{
    Modify,
    openapi::{InfoBuilder, OpenApi, OpenApiBuilder},
};
use utoipa_axum::router::OpenApiRouter;
use web::ApiConventions;

use crate::{Modules, app::MAX_BODY_BYTES};

/// Where the document is served, to anyone, as GraphQL's schema is.
pub const OPENAPI_PATH: &str = "/api/openapi.json";

/// The REST routes of every module that is on, each with its entry in the
/// document. `files` limits uploads and downloads, and `request_timeout` is
/// how long a request may take.
pub(crate) fn rest(
    modules: &Modules,
    files: Option<FileLimits>,
    request_timeout: Duration,
) -> OpenApiRouter {
    let files = match (modules.files.clone(), files) {
        (Some(files), Some(limits)) => files_api::router(files, limits, request_timeout),
        _ => OpenApiRouter::new(),
    };
    let own = OpenApiRouter::with_openapi(root(&modules.service))
        .merge(identity_api::router(
            modules.identity.clone(),
            modules.service.name,
        ))
        .merge(users_api::router(modules.users.clone()))
        .merge(access_api::router(modules.access.clone()))
        .merge(audit_api::router(modules.audit.clone()))
        .merge(files)
        .merge(features_api::router(modules.features.clone()))
        .merge(jobs_api::router(
            modules.jobs.clone(),
            modules.receive_webhook.clone(),
            request_timeout,
        ));
    let project = modules.plugged.routes.iter().cloned();
    project.fold(own, OpenApiRouter::merge)
}

/// The OpenAPI document of every REST route under `/api/v1`, but for those
/// of a module that is off, as `GET /api/openapi.json` serves it and
/// `server/openapi.json` holds it, of every module.
/// `/graphql`, the probes, the page where a person lets an app in with what
/// leads apps to it ([`identity_api::oauth_router`]), and the document
/// itself are not in it.
pub fn openapi(modules: &Modules) -> OpenApi {
    // The limits are no part of the document.
    let files = FileLimits {
        max_bytes: MAX_BODY_BYTES,
        max_uploads: NonZeroUsize::MIN,
        max_downloads: NonZeroUsize::MIN,
    };
    finish(rest(modules, Some(files), Duration::ZERO).into_openapi())
}

/// The document of the modules' routes, with what every route shares.
pub(crate) fn finish(mut api: OpenApi) -> OpenApi {
    ApiConventions {
        own_errors: &[identity_api::TOKEN_PATH],
    }
    .modify(&mut api);
    api
}

/// The document as the text that is served and committed: JSON, indented,
/// with a final newline.
pub fn openapi_json(api: &OpenApi) -> String {
    let mut json = api
        .to_pretty_json()
        .expect("an OpenAPI document holds only strings, numbers, maps and lists");
    json.push('\n');
    json
}

/// The document's title and version, which are the program's, and its
/// description; the modules add the rest.
fn root(service: &Service) -> OpenApi {
    OpenApiBuilder::new()
        .info(
            InfoBuilder::new()
                .title(service.name)
                .version(service.version)
                .description(Some(
                    "The REST API. Every route under `/api/v1` is here, generated from its \
                     handler and its wire types. Errors are RFC 9457 problem details with a \
                     stable `code`, but the token endpoint's, which are OAuth's. A caller \
                     without a token is anonymous; policies decide what each caller may do.",
                ))
                .build(),
        )
        .build()
}

/// Serves the document, which [`openapi_json`] wrote once, at start.
pub(crate) fn serve(document: Bytes) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/json")], document)
}
