use std::sync::Arc;

use files_domain::{
    File, FileError, FileId, FileRepository,
    authorization::{self, GET_FILE, on_file},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::FileView;

/// Fetches a file's record. Needs `files:GetFile` on `urn:bento::files:file/<id>`,
/// with the file's facts in the request: users read their own through
/// `FilesSelfService`. A file the caller may not read is `files.not_found`,
/// like one that does not exist.
#[derive(Clone)]
pub struct GetFile {
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
}

impl GetFile {
    pub fn new(authorizer: Arc<dyn Authorizer>, files: Arc<dyn FileRepository>) -> Self {
        Self { authorizer, files }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<FileView, AppError> {
        let file = readable_file(
            self.authorizer.as_ref(),
            self.files.as_ref(),
            actor,
            FileId::from_uuid(id),
        )
        .await?;
        Ok(FileView::from(&file))
    }
}

/// The file's record, if `actor` may read it (`files:GetFile`), and
/// `files.not_found` if not, or if there is no such file. Shared by
/// [`GetFile`] and [`DownloadFile`](crate::DownloadFile).
pub(crate) async fn readable_file(
    authorizer: &dyn Authorizer,
    files: &dyn FileRepository,
    actor: &Actor,
    id: FileId,
) -> Result<File, AppError> {
    // Policies test the file's facts, so it is loaded first; nothing about
    // it leaves this function unless the caller may read it.
    let file = files.find_by_id(id).await?;
    let request = match &file {
        Some(file) => on_file(GET_FILE, file),
        None => GET_FILE.on(authorization::file(id)),
    };
    authorizer
        .authorize_or_hide(actor, &request, FileError::NotFound.into())
        .await?;
    file.ok_or_else(|| FileError::NotFound.into())
}

#[cfg(test)]
mod tests {
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::testing::FakeAuthorizer;

    use super::*;
    use crate::testing::{stored_file, user};

    #[tokio::test]
    async fn asks_about_the_file_with_its_facts() {
        let files = Arc::new(InMemoryFileRepository::default());
        let ada = Uuid::now_v7();
        let file = stored_file(&files, &InMemoryBlobStore::default(), ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let found = GetFile::new(authorizer.clone(), files)
            .execute(&user(ada), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(found, FileView::from(&file));
        assert_eq!(authorizer.asked(), [on_file(GET_FILE, &file)]);
    }

    #[tokio::test]
    async fn a_file_the_caller_may_not_read_does_not_exist() {
        let files = Arc::new(InMemoryFileRepository::default());
        let file = stored_file(&files, &InMemoryBlobStore::default(), Uuid::now_v7()).await;
        let get = GetFile::new(Arc::new(FakeAuthorizer::deny_all()), files);

        let stranger = get
            .execute(&user(Uuid::now_v7()), file.id().as_uuid())
            .await
            .unwrap_err();
        let anonymous = get
            .execute(&Actor::anonymous(), file.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "files.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
    }

    #[tokio::test]
    async fn a_missing_file_is_not_found() {
        let get = GetFile::new(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(InMemoryFileRepository::default()),
        );

        let err = get
            .execute(&user(Uuid::now_v7()), Uuid::now_v7())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "files.not_found");
    }
}
