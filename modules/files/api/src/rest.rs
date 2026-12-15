use std::fmt::Write;

use axum::{
    Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use files_application::{FileContent, FilesUseCases, UploadFileInput};
use kernel::PageRequest;
use serde::Deserialize;
use uuid::Uuid;
use web::{ApiResult, Bytes, CurrentActor, Json, PageDto, Path, Query};

use crate::dto::FileDto;

/// The files REST routes, mounted by `server`. Each needs the action in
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
pub fn router(use_cases: FilesUseCases, max_bytes: usize) -> Router {
    Router::new()
        .route(
            "/api/v1/files",
            get(list_files)
                .post(upload_file)
                .layer(DefaultBodyLimit::max(max_bytes)),
        )
        .route("/api/v1/files/{id}", get(get_file).delete(delete_file))
        .route("/api/v1/files/{id}/content", get(download_file))
        .with_state(use_cases)
}

#[derive(Debug, Deserialize)]
struct UploadParams {
    name: String,
}

async fn upload_file(
    State(use_cases): State<FilesUseCases>,
    CurrentActor(actor): CurrentActor,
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListFilesParams {
    owner_id: Option<Uuid>,
    /// As sent, so that any value out of range is `page.invalid_limit`.
    limit: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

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

async fn get_file(
    State(use_cases): State<FilesUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<FileDto>> {
    let file = use_cases.get_file.execute(&actor, id).await?;
    Ok(Json(file.into()))
}

/// The content, as an attachment. Browsers save it rather than show it,
/// and would not run anything in it even if shown: whatever users upload,
/// HTML included, cannot act as a page of this API.
async fn download_file(
    State(use_cases): State<FilesUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let FileContent { file, content } = use_cases.download_file.execute(&actor, id).await?;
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
    Ok((headers, content).into_response())
}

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
