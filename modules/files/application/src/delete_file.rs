use std::sync::Arc;

use files_domain::{
    File, FileError, FileId, FileRepository,
    authorization::{self, DELETE_FILE, GET_FILE, on_file},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock, Jobs};
use uuid::Uuid;

use crate::delete_content::removal_of;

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
///
/// The deletion of someone else's file, by anyone a policy lets delete it,
/// such as an admin or a service account, is recorded with it, in one
/// transaction: who deleted it, when, and whose it was (ADR 0054). An
/// owner's deletion of their own file is not, nor one that fails, such as
/// of a file that is gone.
#[derive(Clone)]
pub struct DeleteFile {
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl DeleteFile {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        files: Arc<dyn FileRepository>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            files,
            jobs,
            clock,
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

        // Whose file it is, not who may delete it: the policies decided
        // that.
        let owner = file.owner_id().as_uuid();
        let change = (!actor.is(owner)).then(|| {
            Change::new(
                actor,
                DELETE_FILE,
                authorization::file(id),
                self.clock.now(),
            )
            .principal(owner)
        });
        self.files.delete(id, change.as_ref()).await?;
        if let Some(change) = change {
            change.trace();
        }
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
        self.jobs.enqueue(removal_of(file)?).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use files_domain::{BlobKey, BlobStore, ChangeLog, OwnerId, jobs::DELETE_CONTENT};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{
        Author, ChangeFilter, FixedClock, Page, PageRequest, Timestamp,
        testing::{FakeAuthorizer, FakeJobs, TracedChanges},
    };

    use super::*;
    use crate::testing::{stored_file, user};

    /// When the deletions happen: a day after the files were uploaded.
    fn deleted_at() -> Timestamp {
        "2026-01-02T00:00:00Z".parse().unwrap()
    }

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
            self.delete_from(Arc::new(authorizer), self.files.clone())
        }

        fn delete_from(
            &self,
            authorizer: Arc<FakeAuthorizer>,
            files: Arc<dyn FileRepository>,
        ) -> DeleteFile {
            DeleteFile::new(
                authorizer,
                files,
                self.jobs.clone(),
                Arc::new(FixedClock(deleted_at())),
            )
        }

        /// Every record of a deletion that the store saved, the newest
        /// first.
        async fn records(&self) -> Vec<Change> {
            ChangeLog::list(
                &*self.files,
                &ChangeFilter::default(),
                PageRequest::first(100).unwrap(),
            )
            .await
            .unwrap()
            .into_items()
        }
    }

    /// The files, of which the one found is deleted by another request,
    /// such as its owner's, before this one can delete it.
    struct DeletedMeanwhile(Arc<InMemoryFileRepository>);

    #[async_trait]
    impl FileRepository for DeletedMeanwhile {
        async fn insert(&self, file: &File) -> Result<(), AppError> {
            self.0.insert(file).await
        }

        async fn find_by_id(&self, id: FileId) -> Result<Option<File>, AppError> {
            let found = self.0.find_by_id(id).await?;
            self.0.delete(id, None).await?;
            Ok(found)
        }

        async fn list_by_owner(
            &self,
            owner_id: OwnerId,
            page: PageRequest,
        ) -> Result<Page<File>, AppError> {
            self.0.list_by_owner(owner_id, page).await
        }

        async fn delete(&self, id: FileId, change: Option<&Change>) -> Result<(), AppError> {
            self.0.delete(id, change).await
        }

        async fn some_of_owner(
            &self,
            owner_id: OwnerId,
            until: kernel::Timestamp,
            limit: u32,
        ) -> Result<Vec<File>, AppError> {
            self.0.some_of_owner(owner_id, until, limit).await
        }

        async fn existing_keys(&self, keys: &[BlobKey]) -> Result<Vec<BlobKey>, AppError> {
            self.0.existing_keys(keys).await
        }

        async fn newest_besides(
            &self,
            owner: Option<OwnerId>,
            limit: u32,
        ) -> Result<Vec<BlobKey>, AppError> {
            self.0.newest_besides(owner, limit).await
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
    async fn the_deletion_of_someone_elses_file_is_recorded_with_it() {
        let store = Store::new();
        let (ada, admin) = (Uuid::now_v7(), Uuid::now_v7());
        let file = stored_file(&store.files, &store.blobs, ada).await;
        let traced = TracedChanges::start();

        store
            .delete(FakeAuthorizer::allow_all())
            .execute(&user(admin), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(store.files.find_by_id(file.id()).await.unwrap(), None);
        let [record] = store.records().await.try_into().expect("one record");
        assert_eq!(
            (
                record.by,
                record.action.as_str(),
                record.resource,
                record.at,
                record.related,
                record.principal,
            ),
            (
                Author::User(admin),
                "files:DeleteFile",
                format!("urn:bento::files:file/{}", file.id()),
                deleted_at(),
                None,
                Some(ada),
            ),
            "who deleted whose file, and when, by the clock"
        );
        assert_eq!(traced.actions(), ["files:DeleteFile"], "and logged");
        assert_eq!(
            store.jobs.enqueued().len(),
            1,
            "its content goes, as when its owner deletes it"
        );
    }

    #[tokio::test]
    async fn a_service_account_that_a_policy_allows_is_recorded_as_one() {
        let store = Store::new();
        let (ada, robot) = (Uuid::now_v7(), Uuid::now_v7());
        let file = stored_file(&store.files, &store.blobs, ada).await;
        let traced = TracedChanges::start();

        store
            .delete(FakeAuthorizer::allowing(|actor, request| {
                actor.service_account_id().is_some() && request.action() == DELETE_FILE
            }))
            .execute(&Actor::service_account(robot), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(store.files.find_by_id(file.id()).await.unwrap(), None);
        let [record] = store.records().await.try_into().expect("one record");
        assert_eq!(
            (record.by, record.action.as_str(), record.principal),
            (Author::ServiceAccount(robot), "files:DeleteFile", Some(ada))
        );
        assert_eq!(traced.actions(), ["files:DeleteFile"]);
    }

    #[tokio::test]
    async fn an_owners_deletion_of_their_own_file_is_not_recorded() {
        let store = Store::new();
        let ada = Uuid::now_v7();
        let file = stored_file(&store.files, &store.blobs, ada).await;
        let traced = TracedChanges::start();

        store
            .delete(FakeAuthorizer::allow_all())
            .execute(&user(ada), file.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(store.files.find_by_id(file.id()).await.unwrap(), None);
        assert!(store.records().await.is_empty());
        assert!(traced.actions().is_empty());
    }

    #[tokio::test]
    async fn asks_about_the_file_with_its_facts() {
        let store = Store::new();
        let ada = Uuid::now_v7();
        let file = stored_file(&store.files, &store.blobs, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        store
            .delete_from(authorizer.clone(), store.files.clone())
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
        let traced = TracedChanges::start();

        let err = reader
            .execute(&user(Uuid::now_v7()), file.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        assert!(store.files.find_by_id(file.id()).await.unwrap().is_some());
        assert!(
            store.records().await.is_empty(),
            "a refusal records nothing"
        );
        assert!(traced.actions().is_empty());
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
        let traced = TracedChanges::start();

        let stranger = denied.execute(&user(Uuid::now_v7()), id).await.unwrap_err();
        let anonymous = denied.execute(&Actor::anonymous(), id).await.unwrap_err();
        let missing = allowed
            .execute(&user(Uuid::now_v7()), Uuid::now_v7())
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "files.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
        assert_eq!(missing.code(), "files.not_found");
        assert!(
            store.records().await.is_empty(),
            "neither a refusal nor a file not found records anything"
        );
        assert!(traced.actions().is_empty());
    }

    #[tokio::test]
    async fn a_file_another_request_deleted_first_is_not_found_and_not_recorded() {
        let store = Store::new();
        let file = stored_file(&store.files, &store.blobs, Uuid::now_v7()).await;
        let traced = TracedChanges::start();

        let err = store
            .delete_from(
                Arc::new(FakeAuthorizer::allow_all()),
                Arc::new(DeletedMeanwhile(store.files.clone())),
            )
            .execute(&user(Uuid::now_v7()), file.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "files.not_found");
        assert!(
            store.records().await.is_empty(),
            "a record is saved only with the deletion it records"
        );
        assert!(traced.actions().is_empty());
        assert!(
            store.jobs.enqueued().is_empty(),
            "the request that deleted it removes its content"
        );
    }
}
