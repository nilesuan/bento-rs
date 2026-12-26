use std::sync::Arc;

use files_domain::{BlobStore, FileError, FileId, FileRepository};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::{FileContent, FileView, get_file::readable_file};

/// Fetches a file's record, and opens its content for the caller to read.
/// Needs `files:GetFile`, like [`GetFile`](crate::GetFile): a file the caller
/// may not read is `files.not_found`.
#[derive(Clone)]
pub struct DownloadFile {
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
    blobs: Arc<dyn BlobStore>,
}

impl DownloadFile {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        files: Arc<dyn FileRepository>,
        blobs: Arc<dyn BlobStore>,
    ) -> Self {
        Self {
            authorizer,
            files,
            blobs,
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<FileContent, AppError> {
        let id = FileId::from_uuid(id);
        let file = readable_file(self.authorizer.as_ref(), self.files.as_ref(), actor, id).await?;
        let Some(content) = self.blobs.get(file.blob_key()).await? else {
            // Deleting removes the record before the content, so a file
            // deleted since it was found has no content left either.
            if self.files.find_by_id(id).await?.is_none() {
                return Err(FileError::NotFound.into());
            }
            return Err(AppError::internal(format!(
                "file {id} has a record but no content under {}",
                file.blob_key()
            )));
        };
        Ok(FileContent {
            file: FileView::from(&file),
            content,
        })
    }
}

#[cfg(test)]
mod tests {
    use files_domain::authorization::{GET_FILE, on_file};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::testing::FakeAuthorizer;

    use super::*;
    use crate::testing::{stored_file, user};

    #[tokio::test]
    async fn returns_the_record_and_the_content() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let ada = Uuid::now_v7();
        let file = stored_file(&files, &blobs, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let download = DownloadFile::new(authorizer.clone(), files, blobs)
            .execute(&user(ada), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(download.file, FileView::from(&file));
        assert_eq!(download.content.collect().await.unwrap(), b"hello");
        assert_eq!(authorizer.asked(), [on_file(GET_FILE, &file)]);
    }

    #[tokio::test]
    async fn a_file_the_caller_may_not_read_does_not_exist() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let file = stored_file(&files, &blobs, Uuid::now_v7()).await;

        let err = DownloadFile::new(Arc::new(FakeAuthorizer::deny_all()), files, blobs)
            .execute(&user(Uuid::now_v7()), file.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "files.not_found");
    }

    #[tokio::test]
    async fn a_record_without_content_is_an_internal_error() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let ada = Uuid::now_v7();
        let file = stored_file(&files, &blobs, ada).await;
        blobs.delete(file.blob_key()).await.unwrap();

        let err = DownloadFile::new(Arc::new(FakeAuthorizer::allow_all()), files, blobs)
            .execute(&user(ada), file.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "internal");
    }
}
