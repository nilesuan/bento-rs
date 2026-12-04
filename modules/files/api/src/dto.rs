//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use async_graphql::SimpleObject;
use chrono::{DateTime, Utc};
use files_application::FileView;
use serde::Serialize;
use uuid::Uuid;

/// A file's record. Its content is at `GET /api/v1/files/{id}/content`.
#[derive(Debug, Clone, Serialize, SimpleObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "File")]
pub struct FileDto {
    pub id: Uuid,
    pub owner_id: Uuid,
    /// What a download is saved as.
    pub name: String,
    /// The media type, with any parameters: `text/plain; charset=utf-8`.
    pub content_type: String,
    /// The size of the content, in bytes.
    pub size_bytes: u64,
    pub created_at: DateTime<Utc>,
}

impl From<FileView> for FileDto {
    fn from(file: FileView) -> Self {
        Self {
            id: file.id,
            owner_id: file.owner_id,
            name: file.name,
            content_type: file.content_type,
            size_bytes: file.size_bytes,
            created_at: file.created_at,
        }
    }
}
