use kernel::AppError;

/// Everything that can go wrong in the files domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error(
        "name must be 1 to 255 characters, without slashes, backslashes, control \
         characters or text-direction overrides"
    )]
    InvalidName,
    #[error("content type must be a media type, such as image/png or text/plain; charset=utf-8")]
    InvalidContentType,
    #[error("a file over 10 MiB has to say how large it is before it is sent (Content-Length)")]
    SizeRequired,
    #[error(
        "the content does not begin as files of its content type do: send the type that it is, \
         or application/octet-stream"
    )]
    ContentTypeMismatch,
    #[error("file not found")]
    NotFound,
}

/// Where the module's error codes are defined, but for the two of the limits
/// on transfers at once, which only `files-api` knows (`places.rs`). Codes
/// are part of the API: never change one that has shipped.
impl From<FileError> for AppError {
    fn from(err: FileError) -> Self {
        let message = err.to_string();
        match err {
            FileError::InvalidName => AppError::validation("files.invalid_name", message),
            FileError::InvalidContentType => {
                AppError::validation("files.invalid_content_type", message)
            }
            FileError::SizeRequired => AppError::too_large("files.size_required", message),
            FileError::ContentTypeMismatch => {
                AppError::validation("files.content_type_mismatch", message)
            }
            FileError::NotFound => AppError::not_found("files.not_found", message),
        }
    }
}

/// Internal error source proving that a file insert did not save its record.
#[derive(Debug, thiserror::Error)]
#[error("file record was not saved: {0}")]
pub struct FileInsertNotSaved(#[source] Box<dyn std::error::Error + Send + Sync>);

impl FileInsertNotSaved {
    /// Creates an internal error without changing its client-facing code.
    pub fn app_error(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> AppError {
        AppError::internal(Self(source.into()))
    }

    pub fn is_reported_by(error: &AppError) -> bool {
        std::error::Error::source(error).is_some_and(|source| source.is::<Self>())
    }
}
