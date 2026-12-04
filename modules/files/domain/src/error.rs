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
    #[error("file not found")]
    NotFound,
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<FileError> for AppError {
    fn from(err: FileError) -> Self {
        let message = err.to_string();
        match err {
            FileError::InvalidName => AppError::validation("files.invalid_name", message),
            FileError::InvalidContentType => {
                AppError::validation("files.invalid_content_type", message)
            }
            FileError::NotFound => AppError::not_found("files.not_found", message),
        }
    }
}
