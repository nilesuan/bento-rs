use std::{fmt::Write, sync::Arc, time::Duration};

use axum::{
    Extension,
    body::Body,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use files_application::{FileContent, FilesUseCases, UploadFileInput};
use http_body_util::{BodyExt as _, Full};
use kernel::{AppError, PageRequest};
use serde::Deserialize;
use tokio::sync::Semaphore;
use utoipa::IntoParams;
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};
use uuid::Uuid;
use web::{ApiResult, Bytes, CurrentActor, CurrentUser, Json, PageDto, Path, Query};

use crate::dto::FileDto;

/// The files REST routes, mounted by `framework`. Each needs the action in
/// brackets; users get them for their own files from the built-in
/// `FilesSelfService` policy.
///
/// - `POST   /api/v1/files?name=<name>` uploads the request body as a file
///   for the signed-in user (`files:UploadFile`, 201). Its `Content-Type`
///   is the file's media type, `application/octet-stream` if absent. A body
///   over `max_bytes` gets a 413.
/// - `GET    /api/v1/files?ownerId&limit&after&before` a page of an owner's
///   files, yours by default (`files:ListFiles`, then `files:ListFiles` and
///   `files:GetFile` for each file on the page: one refused refuses the page)
/// - `GET    /api/v1/files/{id}` fetches a file's record (`files:GetFile`)
/// - `GET    /api/v1/files/{id}/content` downloads its content (`files:GetFile`)
/// - `DELETE /api/v1/files/{id}` deletes it (`files:DeleteFile`, 204)
///
/// Uploads are REST only: GraphQL has no standard way to send a body.
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078). The upload's body,
/// which is the file whatever its media type, is described by hand.
pub fn router(use_cases: FilesUseCases, max_bytes: usize) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(list_files, upload_file).layer(DefaultBodyLimit::max(max_bytes)))
        .routes(routes!(get_file, delete_file))
        .routes(routes!(download_file).layer(Extension(Arc::new(Semaphore::new(
            MAX_CONCURRENT_DOWNLOADS,
        )))))
        .with_state(use_cases)
}

/// How many downloads may be in flight at once. A download holds the whole
/// content in memory until the client has read it, so this bounds the
/// memory that downloads can pin to this many files of `FILES_MAX_BYTES`.
/// Another download gets a 429 until one finishes.
const MAX_CONCURRENT_DOWNLOADS: usize = 32;

#[derive(Debug, Deserialize, IntoParams)]
struct UploadParams {
    /// What a download of the file is saved as.
    name: String,
}

/// Uploads a file.
///
/// The request body, whatever its media type, for the signed-in user
/// (`files:UploadFile`). Its `Content-Type` is the file's media type,
/// `application/octet-stream` if absent. A body over `FILES_MAX_BYTES`
/// gets a 413. GraphQL has no upload: a GraphQL request is JSON.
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
    State(use_cases): State<FilesUseCases>,
    // Refuse a caller who is not a user here, before the body is read, so an
    // unauthenticated upload cannot tie up a worker reading its body
    // (GHSA-cwx3-gmf8-v3hc). The use case still authorizes the upload.
    CurrentUser(actor): CurrentUser,
    Query(params): Query<UploadParams>,
    headers: HeaderMap,
    Bytes(content): Bytes,
) -> ApiResult<(StatusCode, Json<FileDto>)> {
    // A value that is not text cannot be a media type: the use case says so.
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
    let file = use_cases
        .upload_file
        .execute(
            &actor,
            UploadFileInput {
                name: params.name,
                content_type,
                content: content.into(),
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(file.into())))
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
/// this API.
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
    State(use_cases): State<FilesUseCases>,
    Extension(downloads): Extension<Arc<Semaphore>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    // Take a slot before the content is read into memory: a refused download
    // costs nothing, and the slot is held until the response body is dropped.
    let permit = downloads.try_acquire_owned().map_err(|_| {
        AppError::too_many_requests(
            "files.too_many_downloads",
            "too many downloads are in progress; try again shortly",
            Duration::from_secs(1),
        )
    })?;
    let FileContent { file, content } = use_cases.download_file.execute(&actor, id).await?;
    // The body owns the permit, so the buffer is counted for as long as a
    // slow client keeps it alive, not only while the handler runs.
    let body = Body::new(Full::new(axum::body::Bytes::from(content)).map_frame(move |frame| {
        let _held = &permit;
        frame
    }));
    let content_type = HeaderValue::from_str(&file.content_type)
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let headers = [
        (header::CONTENT_TYPE, content_type),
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
    Ok((headers, body).into_response())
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
    use super::*;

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
