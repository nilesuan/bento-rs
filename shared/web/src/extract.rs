//! axum's extractors, with rejections in the problem-details format.

use axum::{
    extract::{
        FromRequest, FromRequestParts, Request,
        rejection::{BytesRejection, JsonRejection, PathRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use kernel::AppError;
use serde::Serialize;
use utoipa::{
    PartialSchema, ToSchema,
    openapi::{KnownFormat, ObjectBuilder, RefOr, Schema, SchemaFormat, Type},
};

use crate::ApiError;

/// `axum::Json`, but a malformed body becomes a 422 problem response.
/// Also usable as a response body.
#[derive(Debug, Clone, Copy, Default, FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub struct Json<T>(pub T);

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        axum::Json(self.0).into_response()
    }
}

/// The raw body, as `axum::body::Bytes`, but a body over the route's limit
/// becomes a 413 problem response (`request.too_large`). Set the limit with
/// `axum::extract::DefaultBodyLimit::max`: `framework` sets 64 KiB for every
/// route, and the upload route its own. Where nothing sets one, axum's
/// default is 2 MB.
#[derive(Debug, Clone, Default)]
pub struct Bytes(pub axum::body::Bytes);

/// In the OpenAPI document, raw bytes: a string in the `binary` format,
/// which OpenAPI tools read as a file's content. Describe a body of raw
/// bytes, sent or answered, as `inline(Bytes)`: `Vec<u8>` would be an array
/// of integers.
impl PartialSchema for Bytes {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
            .into()
    }
}

impl ToSchema for Bytes {}

impl<S: Send + Sync> FromRequest<S> for Bytes {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        axum::body::Bytes::from_request(request, state)
            .await
            .map(Self)
            .map_err(ApiError::from)
    }
}

/// `axum::extract::Path`, but a malformed segment becomes a 422 problem response.
#[derive(Debug, Clone, Copy, Default, FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub struct Path<T>(pub T);

/// `axum::extract::Query`, but a malformed query string becomes a 422 problem response.
#[derive(Debug, Clone, Copy, Default, FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(ApiError))]
pub struct Query<T>(pub T);

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        Self(body_error(rejection.status(), rejection.body_text()))
    }
}

impl From<BytesRejection> for ApiError {
    fn from(rejection: BytesRejection) -> Self {
        Self(body_error(rejection.status(), rejection.body_text()))
    }
}

/// A body over the limit is `request.too_large` (413); any other problem
/// with it is `request.invalid_body` (422).
fn body_error(status: StatusCode, text: String) -> AppError {
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        AppError::too_large("request.too_large", "the request body is too large")
    } else {
        AppError::validation("request.invalid_body", text)
    }
}

impl From<PathRejection> for ApiError {
    fn from(rejection: PathRejection) -> Self {
        Self(AppError::validation(
            "request.invalid_path",
            rejection.body_text(),
        ))
    }
}

impl From<QueryRejection> for ApiError {
    fn from(rejection: QueryRejection) -> Self {
        Self(AppError::validation(
            "request.invalid_query",
            rejection.body_text(),
        ))
    }
}
