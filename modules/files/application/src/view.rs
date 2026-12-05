use chrono::{DateTime, Utc};
use files_domain::File;
use uuid::Uuid;

/// A file's record as use cases return it: plain data, safe to hand to any
/// transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileView {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub name: String,
    /// With its parameters: `text/plain; charset=utf-8`.
    pub content_type: String,
    pub size_bytes: u64,
    pub created_at: DateTime<Utc>,
}

impl From<&File> for FileView {
    fn from(file: &File) -> Self {
        Self {
            id: file.id().as_uuid(),
            owner_id: file.owner_id().as_uuid(),
            name: file.name().as_str().to_owned(),
            content_type: file.content_type().as_str().to_owned(),
            size_bytes: file.size_bytes(),
            created_at: file.created_at(),
        }
    }
}

/// A file's record and its content, for a download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
    pub file: FileView,
    pub content: Vec<u8>,
}
