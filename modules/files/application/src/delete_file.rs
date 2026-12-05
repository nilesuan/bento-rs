use std::sync::Arc;

use files_domain::{
    File, FileError, FileId, FileRepository,
    authorization::{self, DELETE_FILE, GET_FILE, on_file},
    jobs::DELETE_CONTENT,
};
use kernel::{Actor, AppError, Authorizer, Jobs, NewJob};
use uuid::Uuid;

use crate::delete_content::ContentToDelete;

/// Deletes a file: its record, then, in the background, its content. Needs
/// `files:DeleteFile` on `urn:bento::files:file/<id>`, with the file's facts: users
/// delete their own through `FilesSelfService`.
///
/// Someone who may read the file but not delete it is told so (403); to
/// anyone else it does not exist (404).
///
/// Once the record is gone the file is gone. Its content is removed by a
/// `files:DeleteContent` job ([`DeleteContent`](crate::DeleteContent)),
/// tried again while the store does not answer. If the job cannot be
/// queued, the content is logged and left behind, as space no record uses.
#[derive(Clone)]
pub struct DeleteFile {
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
    jobs: Arc<dyn Jobs>,
}

impl DeleteFile {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        files: Arc<dyn FileRepository>,
        jobs: Arc<dyn Jobs>,
    ) -> Self {
        Self {
            authorizer,
            files,
            jobs,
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
        if let Err(err) = self.remove_content(&file).await {
            tracing::warn!(
                key = %file.blob_key(),
                error = ?err,
                "could not queue the removal of a deleted file's content; it is left behind"
            );
        }
        Ok(())
    }

    async fn remove_content(&self, file: &File) -> Result<(), AppError> {
        let content = ContentToDelete {
            key: file.blob_key().to_string(),
        };
        self.jobs
            .enqueue(NewJob::new(DELETE_CONTENT, &content)?)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use files_domain::BlobStore;
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::testing::{FakeAuthorizer, FakeJobs};

    use super::*;
    use crate::testing::{stored_file, user};

    struct Store {
        files: Arc<InMemoryFileRepository>,
        blobs: Arc<InMemoryBlobStore>,
        jobs: Arc<FakeJobs>,
    }

    impl Store {
        fn new() -> Self {
            Self::with(FakeJobs::new())
        }

        fn with(jobs: FakeJobs) -> Self {
            Self {
                files: Arc::new(InMemoryFileRepository::default()),
                blobs: Arc::new(InMemoryBlobStore::default()),
                jobs: Arc::new(jobs),
            }
        }

        fn delete(&self, authorizer: FakeAuthorizer) -> DeleteFile {
            DeleteFile::new(Arc::new(authorizer), self.files.clone(), self.jobs.clone())
        }
    }

    #[tokio::test]
    async fn removes_the_record_and_queues_the_removal_of_the_content() {
        let store = Store::new();
        let ada = Uuid::now_v7();
        let file = stored_file(&store.files, &store.blobs, ada).await;

        store
            .delete(FakeAuthorizer::allow_all())
            .execute(&user(ada), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(store.files.find_by_id(file.id()).await.unwrap(), None);
        let queued = store.jobs.enqueued();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind(), DELETE_CONTENT);
        assert_eq!(
            queued[0].payload(),
            format!(r#"{{"key":"{}"}}"#, file.blob_key())
        );
        assert!(
            store.blobs.get(file.blob_key()).await.unwrap().is_some(),
            "until the job runs"
        );
    }

    #[tokio::test]
    async fn the_file_is_deleted_even_when_the_queue_does_not_answer() {
        let store = Store::with(FakeJobs::down());
        let ada = Uuid::now_v7();
        let file = stored_file(&store.files, &store.blobs, ada).await;

        store
            .delete(FakeAuthorizer::allow_all())
            .execute(&user(ada), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(store.files.find_by_id(file.id()).await.unwrap(), None);
        assert!(
            store.blobs.get(file.blob_key()).await.unwrap().is_some(),
            "left behind, and logged"
        );
    }

    #[tokio::test]
    async fn asks_about_the_file_with_its_facts() {
        let store = Store::new();
        let ada = Uuid::now_v7();
        let file = stored_file(&store.files, &store.blobs, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        DeleteFile::new(authorizer.clone(), store.files.clone(), store.jobs.clone())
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
