use std::{fmt::Write, num::NonZeroUsize, sync::Arc, time::Duration};

use async_trait::async_trait;
use axum::{
    body::{self, Body},
    extract::{DefaultBodyLimit, FromRef, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use files_application::{
    Content, FileContent, FilesUseCases, Pieces, UploadContent, UploadFileInput,
};
use futures_util::stream;
use kernel::{AppError, PageRequest};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};
use uuid::Uuid;
use web::{
    ApiError, ApiResult, Blocks, Bytes, CurrentActor, CurrentUser, Json, PageDto, Path, Place,
    Places, PlacesFor, Query, log_if_internal,
};

use crate::dto::FileDto;

/// What the routes take.
#[derive(Debug, Clone, Copy)]
pub struct FileLimits {
    /// The largest upload, in bytes (`FILES_MAX_BYTES`).
    pub max_bytes: usize,
    /// How many uploads one process carries at once (`FILES_MAX_UPLOADS`). A
    /// caller has a quarter of them at most, but one at least.
    pub max_uploads: NonZeroUsize,
    /// How many downloads, in the same way (`FILES_MAX_DOWNLOADS`).
    pub max_downloads: NonZeroUsize,
}

/// How many files the process carries at once, those that come in apart from
/// those that go out. An upload holds up to 13 MiB of memory for as long as
/// its client takes, and a download up to 1 MiB for a store such as S3.
const UPLOADS: PlacesFor = PlacesFor {
    what: "a transfer",
    set_by: "FILES_MAX_UPLOADS",
    too_many: (
        "files.too_many_transfers",
        "you have as many transfers under way as one caller may: try again once one of them has \
         ended",
    ),
    full: (
        "files.at_capacity",
        "this server carries as many transfers as it may: try again in a moment",
    ),
};
const DOWNLOADS: PlacesFor = PlacesFor {
    set_by: "FILES_MAX_DOWNLOADS",
    ..UPLOADS
};

#[derive(Clone, FromRef)]
struct Files {
    use_cases: FilesUseCases,
    #[from_ref(skip)]
    uploads: Places,
    #[from_ref(skip)]
    downloads: Places,
}

/// The files REST routes, mounted by `framework`. Each needs the action in
/// brackets; users get them for their own files from the built-in
/// `FilesSelfService` policy.
///
/// - `POST   /api/v1/files?name=<name>` uploads the request body as a file
///   for the signed-in user (`files:UploadFile`, 201). Its `Content-Type`
///   is the file's media type, `application/octet-stream` if absent. Where
///   files of that type begin in a way of their own, as PNG images do, a
///   body that does not begin so gets a 422. It goes to the store as it
///   arrives. A body over `max_bytes` gets a 413, and so does one over
///   10 MiB that does not say how large it is
/// - `GET    /api/v1/files?ownerId&limit&after&before` a page of an owner's
///   files, yours by default (`files:ListFiles`, then `files:ListFiles` and
///   `files:GetFile` for each file on the page: one refused refuses the page)
/// - `GET    /api/v1/files/{id}` fetches a file's record (`files:GetFile`)
/// - `GET    /api/v1/files/{id}/content` downloads its content
///   (`files:GetFile`), as the store gives it
/// - `DELETE /api/v1/files/{id}` deletes it (`files:DeleteFile`, 204)
///
/// Uploads are REST only: GraphQL has no standard way to send a body.
///
/// Past `max_uploads` or `max_downloads` at once, or a quarter of them for one
/// caller, one more waits for 5 seconds, or for half of `request_timeout`,
/// which is how long a request may take, if that is less. Then it gets a 503
/// or a 429.
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078). The upload's body,
/// which is the file whatever its media type, is described by hand.
pub fn router(
    use_cases: FilesUseCases,
    limits: FileLimits,
    request_timeout: Duration,
) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(list_files, upload_file).layer(DefaultBodyLimit::max(limits.max_bytes)))
        .routes(routes!(get_file, delete_file))
        .routes(routes!(download_file))
        .with_state(Files {
            use_cases,
            uploads: Places::new(UPLOADS, limits.max_uploads, request_timeout),
            downloads: Places::new(DOWNLOADS, limits.max_downloads, request_timeout),
        })
}

#[derive(Debug, Deserialize, IntoParams)]
struct UploadParams {
    /// What a download of the file is saved as.
    name: String,
}

/// Uploads a file.
///
/// The request body, whatever its media type, for the signed-in user
/// (`files:UploadFile`). Its `Content-Type` is the file's media type,
/// `application/octet-stream` if absent. Where it is a type whose files
/// begin in a way of their own, a body that does not begin so gets a 422,
/// `files.content_type_mismatch`, and nothing is stored: PNG, JPEG, GIF,
/// WebP, BMP and ICO images, PDF, ZIP and gzip. A body over `FILES_MAX_BYTES`
/// gets a 413, and so does one over 10 MiB that does not say how large it is
/// (`Content-Length`). Where the caller, or the server, has as many uploads
/// under way as it may, one more waits for up to 5 seconds, then gets a 429
/// or a 503, whose `Retry-After` says when to try again. GraphQL has no
/// upload: a GraphQL request is JSON.
#[utoipa::path(
    post,
    path = "/api/v1/files",
    tag = "files",
    params(UploadParams),
    request_body(
        content = inline(Bytes),
        content_type = "*/*",
        description = "The file's content: its `Content-Type` is the file's media type."
    ),
    responses((status = CREATED, description = "The file's record.", body = FileDto))
)]
async fn upload_file(
    State(files): State<Files>,
    // Refuse a caller who is not a user here, before the body is read, so an
    // unauthenticated upload cannot tie up a worker reading its body
    // (GHSA-cwx3-gmf8-v3hc). The use case still authorizes the upload.
    CurrentUser(actor): CurrentUser,
    Query(params): Query<UploadParams>,
    headers: HeaderMap,
    body: Blocks,
) -> axum::response::Result<(StatusCode, Json<FileDto>)> {
    let _place = files.uploads.take(&actor).await?;
    // A value that is not text cannot be a media type: the use case says so.
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
    let file = files
        .use_cases
        .upload_file
        .execute(
            &actor,
            UploadFileInput {
                name: params.name,
                content_type,
                content: match body.size() {
                    Some(size) => UploadContent::OfKnownSize(Content::new(size, Sent(body))),
                    None => UploadContent::OfUnknownSize(Box::new(Sent(body))),
                },
            },
        )
        .await
        .map_err(ApiError)?;
    Ok((StatusCode::CREATED, Json(file.into())))
}

/// A file, on its way from the client.
struct Sent(Blocks);

#[async_trait]
impl Pieces for Sent {
    async fn next(&mut self) -> Result<Option<body::Bytes>, AppError> {
        self.0.next().await
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
struct ListFilesParams {
    /// The user whose files to list: the caller by default.
    owner_id: Option<Uuid>,
    /// How many files a page holds.
    // As sent, so that any value out of range is `page.invalid_limit`.
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
    /// The `nextCursor` of the page before the one wanted.
    after: Option<String>,
    /// The `previousCursor` of the page after the one wanted.
    before: Option<String>,
}

/// A page of an owner's files.
///
/// Yours by default, the newest first (`files:ListFiles`, then
/// `files:ListFiles` and `files:GetFile` for each file on the page: one
/// refused refuses the page).
#[utoipa::path(
    get,
    path = "/api/v1/files",
    tag = "files",
    params(ListFilesParams),
    responses((status = OK, description = "A page of files.", body = PageDto<FileDto>))
)]
async fn list_files(
    State(use_cases): State<FilesUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(params): Query<ListFilesParams>,
) -> ApiResult<Json<PageDto<FileDto>>> {
    let page = PageRequest::new(
        params.limit.as_deref(),
        params.after.as_deref(),
        params.before.as_deref(),
    )?;
    let files = use_cases
        .list_files
        .execute(&actor, params.owner_id, page)
        .await?;
    Ok(Json(PageDto::new(files)))
}

/// A file's record.
///
/// `files:GetFile`.
#[utoipa::path(
    get,
    path = "/api/v1/files/{id}",
    tag = "files",
    params(("id" = Uuid, Path, description = "The file's id.")),
    responses((status = OK, description = "The file's record.", body = FileDto))
)]
async fn get_file(
    State(use_cases): State<FilesUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<FileDto>> {
    let file = use_cases.get_file.execute(&actor, id).await?;
    Ok(Json(file.into()))
}

/// Downloads a file's content.
///
/// As an attachment, in its own media type (`files:GetFile`). Browsers
/// save it rather than show it, and would not run anything in it even if
/// shown: whatever users upload, HTML included, cannot act as a page of
/// this API. Where the caller, or the server, has as many downloads under way
/// as it may, one more waits for up to 5 seconds, then gets a 429 or a 503,
/// whose `Retry-After` says when to try again. A download that breaks off
/// brought fewer bytes than its `Content-Length` says.
#[utoipa::path(
    get,
    path = "/api/v1/files/{id}/content",
    tag = "files",
    params(("id" = Uuid, Path, description = "The file's id.")),
    responses((
        status = OK,
        description = "The content, in the file's media type.",
        content_type = "*/*",
        body = inline(Bytes),
        headers(("Content-Disposition" = String, description = "`attachment`, with the file's name."))
    ))
)]
async fn download_file(
    State(files): State<Files>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> axum::response::Result<Response> {
    let place = files.downloads.take(&actor).await?;
    let FileContent { file, content } = files
        .use_cases
        .download_file
        .execute(&actor, id)
        .await
        .map_err(ApiError)?;
    let content_type = HeaderValue::from_str(&file.content_type)
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let headers = [
        (header::CONTENT_TYPE, content_type),
        (header::CONTENT_LENGTH, HeaderValue::from(content.size())),
        (header::CONTENT_DISPOSITION, attachment(&file.name)),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
        (
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox"),
        ),
        (
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        ),
    ];
    Ok((headers, on_its_way(content, place)).into_response())
}

/// A file, as its client takes it. It has its place until the last of it is
/// written to the client's connection, or that is gone.
fn on_its_way(content: Content, place: Place) -> Body {
    let start = (content, Arc::new(place));
    let pieces = stream::try_unfold(start, async |(mut content, place)| {
        // The status is on its way too, so whoever serves this can only break
        // off, which the client sees.
        let piece = content.next().await.inspect_err(log_if_internal)?;
        Ok::<_, AppError>(piece.map(|piece| {
            let piece = Piece {
                piece,
                _place: place.clone(),
            };
            (body::Bytes::from_owner(piece), (content, place))
        }))
    });
    Body::from_stream(pieces)
}

/// A piece of a file, with the place of its download. The server lets go of
/// the body as soon as it has the last piece, and it has the whole of a small
/// file at once, whether the client takes any of it or not.
struct Piece {
    piece: body::Bytes,
    _place: Arc<Place>,
}

impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.piece
    }
}

/// Deletes a file.
///
/// `files:DeleteFile`.
#[utoipa::path(
    delete,
    path = "/api/v1/files/{id}",
    tag = "files",
    params(("id" = Uuid, Path, description = "The file's id.")),
    responses((status = NO_CONTENT, description = "Deleted."))
)]
async fn delete_file(
    State(use_cases): State<FilesUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases.delete_file.execute(&actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `attachment; filename="..."; filename*=UTF-8''...` (RFC 6266): the name
/// in UTF-8, percent-encoded (RFC 8187), with a plain ASCII fallback for
/// clients that read only `filename`.
fn attachment(name: &str) -> HeaderValue {
    let fallback: String = name
        .chars()
        .map(|c| match c {
            ' '..='~' if c != '"' && c != '\\' => c,
            _ => '_',
        })
        .collect();
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    HeaderValue::from_str(&format!(
        "attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}"
    ))
    .expect("only printable ASCII is left")
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use futures_util::StreamExt as _;
    use kernel::{Actor, testing::TracedErrors};

    use super::*;

    /// Gives half of a file, and then an error.
    struct BreaksOff {
        given: bool,
    }

    #[async_trait]
    impl Pieces for BreaksOff {
        async fn next(&mut self) -> Result<Option<body::Bytes>, AppError> {
            if self.given {
                return Err(AppError::internal("the line went dead"));
            }
            self.given = true;
            Ok(Some(body::Bytes::from_static(b"hello")))
        }
    }

    /// By then, the client has been told that all is well.
    #[tokio::test]
    async fn a_download_that_breaks_off_is_an_error_which_is_logged() {
        let errors = TracedErrors::start();
        let places = Places::new(DOWNLOADS, NonZeroUsize::MIN, Duration::ZERO);
        let place = async || places.take(&Actor::anonymous()).await.ok();
        let content = Content::new(10, BreaksOff { given: false });

        let body = on_its_way(content, place().await.expect("one is free"));
        assert!(place().await.is_none(), "the download has it");
        to_bytes(body, 10).await.unwrap_err();

        let events = errors.events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].message, "internal error");
        assert_eq!(events[0].errors["error"], ["the line went dead"]);
        assert!(place().await.is_some());
    }

    #[tokio::test]
    async fn a_download_has_its_place_until_its_last_piece_is_gone() {
        let places = Places::new(DOWNLOADS, NonZeroUsize::MIN, Duration::ZERO);
        let place = async || places.take(&Actor::anonymous()).await.ok();
        let content = Content::from(b"hello".to_vec());

        let body = on_its_way(content, place().await.expect("one is free"));
        let mut pieces = body.into_data_stream();
        let last = pieces.next().await.expect("a piece").unwrap();
        assert_eq!(last, "hello");
        drop(pieces);

        assert!(place().await.is_none(), "it is not written yet");
        drop(last);
        assert!(place().await.is_some());
    }

    #[test]
    fn attachments_carry_the_name_in_utf8_and_in_plain_ascii() {
        assert_eq!(
            attachment("Résumé \"final\".pdf"),
            "attachment; filename=\"R_sum_ _final_.pdf\"; \
             filename*=UTF-8''R%C3%A9sum%C3%A9%20%22final%22.pdf"
        );
        assert_eq!(
            attachment("notes.txt"),
            "attachment; filename=\"notes.txt\"; filename*=UTF-8''notes.txt"
        );
    }
}
