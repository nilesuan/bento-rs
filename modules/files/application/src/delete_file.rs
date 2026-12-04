use std::sync::Arc;

use files_domain::{
    BlobStore, FileError, FileId, FileRepository,
    authorization::{self, DELETE_FILE, GET_FILE, on_file},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

/// Deletes a file: its record, then its content. Needs `files:DeleteFile`
/// on `files:file/<id>`, with the file's facts: users delete their own
/// through `FilesSelfService`.
///
/// Someone who may read the file but not delete it is told so (403); to
/// anyone else it does not exist (404).
///
/// Once the record is gone the file is gone, so content that cannot be
/// removed after that is logged and left behind, as space no record uses.
#[derive(Clone)]
pub struct DeleteFile {
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
    blobs: Arc<dyn BlobStore>,
}

impl DeleteFile {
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

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<(), AppError> {
        let id = FileId::from_uuid(id);
        let file = self.files.find_by_id(id).await?;
        let request = match &file {
            Some(file) => on_file(DELETE_FILE, file),
            None => DELETE_FILE.on(authorization::file(id)),
        };
        let read = file.as_ref().map(|file| on_file(GET_FILE, file));
        self.authorizer
            .authorize_or_hide_unless_readable(
                actor,
                &request,
                read.as_ref(),
                FileError::NotFound.into(),
            )
            .await?;
        let file = file.ok_or(FileError::NotFound)?;

        self.files.delete(id).await?;
        if let Err(err) = self.blobs.delete(file.blob_key()).await {
            tracing::warn!(
                key = %file.blob_key(),
                error = ?err,
                "could not remove the content of a deleted file"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::testing::FakeAuthorizer;

    use super::*;
    use crate::testing::{stored_file, user};

    struct Store {
        files: Arc<InMemoryFileRepository>,
        blobs: Arc<InMemoryBlobStore>,
    }

    impl Store {
        fn new() -> Self {
            Self {
                files: Arc::new(InMemoryFileRepository::default()),
                blobs: Arc::new(InMemoryBlobStore::default()),
            }
        }

        fn delete(&self, authorizer: FakeAuthorizer) -> DeleteFile {
            DeleteFile::new(Arc::new(authorizer), self.files.clone(), self.blobs.clone())
        }
    }

    #[tokio::test]
    async fn removes_the_record_and_the_content() {
        let store = Store::new();
        let ada = Uuid::now_v7();
        let file = stored_file(&store.files, &store.blobs, ada).await;
        let authorizer = FakeAuthorizer::allow_all();

        store
            .delete(authorizer)
            .execute(&user(ada), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(store.files.find_by_id(file.id()).await.unwrap(), None);
        assert_eq!(store.blobs.get(file.blob_key()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn asks_about_the_file_with_its_facts() {
        let store = Store::new();
        let ada = Uuid::now_v7();
        let file = stored_file(&store.files, &store.blobs, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        DeleteFile::new(authorizer.clone(), store.files.clone(), store.blobs.clone())
            .execute(&user(ada), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(authorizer.asked(), [on_file(DELETE_FILE, &file)]);
    }

    #[tokio::test]
    async fn callers_who_may_read_the_file_are_told_they_may_not_delete_it() {
        let store = Store::new();
        let file = stored_file(&store.files, &store.blobs, Uuid::now_v7()).await;
        let reader = store.delete(FakeAuthorizer::allowing(|_, request| {
            request.action() == GET_FILE
        }));

        let err = reader
            .execute(&user(Uuid::now_v7()), file.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        assert!(store.files.find_by_id(file.id()).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn to_everyone_else_the_file_does_not_exist() {
        let store = Store::new();
        let id = stored_file(&store.files, &store.blobs, Uuid::now_v7())
            .await
            .id()
            .as_uuid();
        let denied = store.delete(FakeAuthorizer::deny_all());
        let allowed = store.delete(FakeAuthorizer::allow_all());

        let stranger = denied.execute(&user(Uuid::now_v7()), id).await.unwrap_err();
        let anonymous = denied.execute(&Actor::anonymous(), id).await.unwrap_err();
        let missing = allowed
            .execute(&user(Uuid::now_v7()), Uuid::now_v7())
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "files.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
        assert_eq!(missing.code(), "files.not_found");
    }
}
