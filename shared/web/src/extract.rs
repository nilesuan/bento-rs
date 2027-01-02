//! axum's extractors, with rejections in the problem-details format.

use axum::{
    body::Body,
    extract::{
        FromRequest, FromRequestParts, Request,
        rejection::{BytesRejection, JsonRejection, PathRejection, QueryRejection},
    },
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use bytes::BytesMut;
use kernel::AppError;
use serde::{
    Serialize,
    de::{DeserializeOwned, IgnoredAny},
};
use utoipa::{
    PartialSchema, ToSchema,
    openapi::{KnownFormat, ObjectBuilder, RefOr, Schema, SchemaFormat, Type},
};

use crate::{ApiError, objects::Objects};

/// `axum::Json`, but a malformed body becomes a 422 problem response, and so
/// does one with an array where a struct belongs ([`Objects`]); and one that
/// comes in small pieces takes no more memory than another ([`read_whole`]).
/// Also usable as a response body.
#[derive(Debug, Clone, Copy, Default)]
pub struct Json<T>(pub T);

impl<T, S> FromRequest<S> for Json<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        // axum decides whether the media type is JSON's, on a request whose
        // body is here already: one that is not JSON is refused unread.
        let mut typed = Request::new(Body::from("null"));
        if let Some(media_type) = request.headers().get(CONTENT_TYPE) {
            typed.headers_mut().insert(CONTENT_TYPE, media_type.clone());
        }
        let axum::Json(IgnoredAny) = axum::Json::from_request(typed, state).await?;

        let content = read_whole(request, state).await?;
        let axum::Json(Objects(value)) = axum::Json::from_bytes(&content)?;
        Ok(Self(value))
    }
}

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
        let content = read_whole(request, state).await?;
        Ok(Self(content.freeze()))
    }
}

/// Reads a body whole, up to the route's limit, into one buffer that grows
/// with it.
///
/// hyper hands a body over in the pieces that arrive. Each is a slice of the
/// buffer that it was read into, which is 8 KiB or more however little
/// arrived, and which is freed once no slice of it is left. axum's own
/// `Bytes`, with which its `Json` reads, keeps every piece until the last
/// one is here: a body sent a byte at a time held thousands of times its
/// size, for a caller who had not signed in (KI-58). Its `BytesMut` copies
/// each piece, and lets go of it before it takes the next.
async fn read_whole<S: Send + Sync>(
    request: Request,
    state: &S,
) -> Result<BytesMut, BytesRejection> {
    BytesMut::from_request(request, state).await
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
        too_large()
    } else {
        unreadable(text)
    }
}

pub(crate) fn too_large() -> AppError {
    AppError::too_large("request.too_large", "the request body is too large")
}

pub(crate) fn unreadable(why: String) -> AppError {
    AppError::validation("request.invalid_body", why)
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

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering::SeqCst},
        },
        time::Duration,
    };

    use axum::{body::Body, http::header::CONTENT_TYPE};
    use http_body_util::Channel;
    use serde::Deserialize;

    use super::*;
    use crate::Blocks;

    /// A piece of a body: one byte, in a buffer of its own that is counted
    /// for as long as something keeps it.
    struct Piece {
        byte: [u8; 1],
        kept: Arc<AtomicUsize>,
    }

    impl AsRef<[u8]> for Piece {
        fn as_ref(&self) -> &[u8] {
            &self.byte
        }
    }

    impl Drop for Piece {
        fn drop(&mut self) {
            self.kept.fetch_sub(1, SeqCst);
        }
    }

    fn request(content_type: &str, body: Channel<axum::body::Bytes>) -> Request {
        Request::builder()
            .header(CONTENT_TYPE, content_type)
            .body(Body::new(body))
            .expect("a request")
    }

    /// What `T` reads from `content`, sent as JSON a byte at a time, and the
    /// most of those bytes' buffers that were kept at once.
    async fn read_a_byte_at_a_time<T>(content: &str) -> (T, usize)
    where
        T: FromRequest<(), Rejection = ApiError>,
    {
        let kept = Arc::new(AtomicUsize::new(0));
        let (mut sender, body) = Channel::new(1);
        let send = async {
            let mut most = 0;
            for byte in content.bytes() {
                most = most.max(kept.fetch_add(1, SeqCst) + 1);
                let piece = Piece {
                    byte: [byte],
                    kept: kept.clone(),
                };
                let sent = sender.send_data(axum::body::Bytes::from_owner(piece)).await;
                sent.expect("the body is read to its end");
            }
            drop(sender);
            most
        };
        let (read, most) = tokio::join!(
            T::from_request(request("application/json", body), &()),
            send
        );
        let Ok(read) = read else {
            panic!("the body is read");
        };
        (read, most)
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Order {
        note: String,
    }

    /// Every block of a body, as a route might keep them that should not.
    struct Kept(Vec<axum::body::Bytes>);

    impl FromRequest<()> for Kept {
        type Rejection = ApiError;

        async fn from_request(request: Request, (): &()) -> Result<Self, Self::Rejection> {
            let mut blocks = Blocks::from_request(request, &()).await?;
            let mut kept = Vec::new();
            while let Some(block) = blocks.next().await? {
                kept.push(block);
            }
            Ok(Self(kept))
        }
    }

    /// Each buffer that hyper reads into is 8 KiB or more, however little
    /// of a body it holds (KI-58).
    #[tokio::test]
    async fn a_body_sent_a_byte_at_a_time_keeps_a_few_of_its_buffers_at_most() {
        let note = "n".repeat(1_000);
        let content = format!(r#"{{"note":"{note}"}}"#);

        let (Json(order), of_json) = read_a_byte_at_a_time::<Json<Order>>(&content).await;
        let (Bytes(bytes), of_bytes) = read_a_byte_at_a_time::<Bytes>(&content).await;
        let (Kept(blocks), of_blocks) = read_a_byte_at_a_time::<Kept>(&content).await;

        assert_eq!(order, Order { note });
        assert_eq!(bytes, content);
        assert_eq!(blocks.concat(), content.as_bytes());
        // One being sent, one in the channel, one being read.
        assert!(of_json <= 3, "{of_json} buffers were kept at once");
        assert!(of_bytes <= 3, "{of_bytes} buffers were kept at once");
        assert!(of_blocks <= 3, "{of_blocks} buffers were kept at once");
    }

    /// serde alone would take the array's item for the first field.
    #[tokio::test]
    async fn an_array_in_place_of_an_object_is_an_invalid_body() {
        let request = Request::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(r#"["n"]"#))
            .expect("a request");

        let refused = Json::<Order>::from_request(request, &()).await;

        let ApiError(err) = refused.expect_err("an array is no order");
        assert_eq!(err.code(), "request.invalid_body");
        assert!(
            err.to_string()
                .contains("invalid type: sequence, expected struct Order"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_body_that_is_not_json_is_refused_before_it_is_read() {
        let (sender, body) = Channel::new(1);

        let refused = Json::<Order>::from_request(request("text/plain", body), &());
        let refused = tokio::time::timeout(Duration::from_secs(5), refused).await;

        let ApiError(err) = refused
            .expect("it does not wait for the body")
            .expect_err("text is not JSON");
        assert_eq!(err.code(), "request.invalid_body");
        assert!(
            err.to_string().contains("Content-Type: application/json"),
            "{err}"
        );
        drop(sender);
    }
}
