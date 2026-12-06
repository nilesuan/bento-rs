use std::sync::Arc;

use files_domain::{
    BlobStore, ContentType, File, FileInsertNotSaved, FileName, FileRepository, OwnerId,
    authorization::{UPLOAD_FILE, on_file},
};
use kernel::{Actor, AppError, Authorizer, Clock};

use crate::FileView;

#[derive(Debug, Clone)]
pub struct UploadFileInput {
    /// What the file is called: what a download is saved as.
    pub name: String,
    /// Its media type; `None` for `application/octet-stream`.
    pub content_type: Option<String>,
    pub content: Vec<u8>,
}

/// Stores a file for the signed-in user, who becomes its owner.
///
/// Needs `files:UploadFile` on `urn:bento::files:file/<id>` of the new file, with its
/// owner (`files:OwnerId`), media type (`files:ContentType`) and size
/// (`files:Size`), so that a policy can, for example, accept only images,
/// or cap the size for a role.
///
/// The content is stored before the record. A failure in between leaves
/// content that no record points to, never a record without content.
#[derive(Clone)]
pub struct UploadFile {
    owners: Arc<dyn kernel::ActiveUsers>,
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
    blobs: Arc<dyn BlobStore>,
    jobs: Arc<dyn kernel::Jobs>,
    clock: Arc<dyn Clock>,
}

impl UploadFile {
    pub fn new(
        owners: Arc<dyn kernel::ActiveUsers>,
        authorizer: Arc<dyn Authorizer>,
        files: Arc<dyn FileRepository>,
        blobs: Arc<dyn BlobStore>,
        jobs: Arc<dyn kernel::Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            owners,
            authorizer,
            files,
            blobs,
            jobs,
            clock,
        }
    }

    async fn retry_discard(&self, file: &File) -> Result<(), AppError> {
        self.jobs.enqueue(crate::delete_content::removal_of(file)?).await.inspect_err(|err| {
            tracing::error!(key = %file.blob_key(), error = ?err, "could not queue cleanup of an unreferenced blob");
        })?;
        Ok(())
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        input: UploadFileInput,
    ) -> Result<FileView, AppError> {
        // A file needs an owner, and only a user can be one.
        let owner_id = OwnerId::from_uuid(actor.require_user()?);
        // Policies test the file's facts, normalized, so the record is made
        // first. Nothing is stored unless the caller may upload it.
        let name = FileName::parse(&input.name)?;
        let content_type = match input.content_type.as_deref() {
            Some(value) => ContentType::parse(value)?,
            None => ContentType::octet_stream(),
        };
        let file = File::upload(
            owner_id,
            name,
            content_type,
            input.content.len() as u64,
            self.clock.now(),
        );
        self.authorizer
            .authorize(actor, &on_file(UPLOAD_FILE, &file))
            .await?;

        self.blobs.put(file.blob_key(), input.content).await?;
        // Acquire after blob I/O. If deletion won, the record has never
        // been submitted, so its content is safe to remove.
        let admission = self.owners.admit(owner_id.as_uuid()).await;
        let _permit = match admission {
            Ok(Some(permit)) => permit,
            missed => {
                if let Err(storage) = self.blobs.delete(file.blob_key()).await {
                    self.retry_discard(&file).await?;
                    return Err(storage);
                }
                return Err(missed
                    .err()
                    .unwrap_or_else(|| files_domain::FileError::NotFound.into()));
            }
        };
        if let Err(err) = self.files.insert(&file).await {
            if FileInsertNotSaved::is_reported_by(&err) {
                if self.blobs.delete(file.blob_key()).await.is_err() {
                    self.retry_discard(&file).await?;
                }
            } else {
                tracing::warn!(
                    key = %file.blob_key(),
                    "kept file content because saving the record had an unknown outcome"
                );
            }
            return Err(err);
        }
        Ok(FileView::from(&file))
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use files_domain::{FileId, authorization::SIZE};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{Page, PageRequest, testing::FakeAuthorizer};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{clock, user};

    fn input(content_type: Option<&str>) -> UploadFileInput {
        UploadFileInput {
            name: "notes.txt".to_owned(),
            content_type: content_type.map(str::to_owned),
            content: b"hello".to_vec(),
        }
    }

    struct Live;
    #[async_trait]
    impl kernel::ActiveUsers for Live {
        async fn admit(&self, _: Uuid) -> Result<Option<kernel::UserPermit>, AppError> {
            Ok(Some(Box::new(())))
        }
    }

    fn upload(
        authorizer: Arc<FakeAuthorizer>,
        files: Arc<dyn FileRepository>,
        blobs: &Arc<InMemoryBlobStore>,
    ) -> UploadFile {
        UploadFile::new(
            Arc::new(Live),
            authorizer,
            files,
            blobs.clone(),
            Arc::new(kernel::testing::FakeJobs::new()),
            Arc::new(clock()),
        )
    }

    #[tokio::test]
    async fn removes_uploaded_content_when_the_owner_is_gone_at_commit() {
        struct Gone(Arc<InMemoryBlobStore>);
        #[async_trait]
        impl kernel::ActiveUsers for Gone {
            async fn admit(&self, _: Uuid) -> Result<Option<kernel::UserPermit>, AppError> {
                assert!(!self.0.is_empty(), "the blob write has finished");
                Ok(None)
            }
        }
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let upload = UploadFile::new(
            Arc::new(Gone(blobs.clone())),
            Arc::new(FakeAuthorizer::allow_all()),
            files.clone(),
            blobs.clone(),
            Arc::new(kernel::testing::FakeJobs::new()),
            Arc::new(clock()),
        );
        let id = Uuid::now_v7();
        assert!(upload.execute(&user(id), input(None)).await.is_err());
        assert!(blobs.is_empty());
        assert!(
            files
                .some_of_owner(OwnerId::from_uuid(id), 1)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn stores_the_record_and_the_content_for_the_caller() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let ada = Uuid::now_v7();

        let view = upload(authorizer.clone(), files.clone(), &blobs)
            .execute(&user(ada), input(Some("Text/Plain; charset=utf-8")))
            .await
            .unwrap();

        assert_eq!(view.owner_id, ada);
        assert_eq!(view.name, "notes.txt");
        assert_eq!(view.content_type, "text/plain; charset=utf-8");
        assert_eq!(view.size_bytes, 5);
        let stored = files
            .find_by_id(FileId::from_uuid(view.id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            blobs.get(stored.blob_key()).await.unwrap(),
            Some(b"hello".to_vec())
        );
        assert_eq!(authorizer.asked(), [on_file(UPLOAD_FILE, &stored)]);
        assert_eq!(
            authorizer.asked()[0].values(SIZE),
            Some(&["5".to_owned()][..])
        );
    }

    #[tokio::test]
    async fn content_of_no_stated_type_is_an_octet_stream() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(InMemoryFileRepository::default()),
            &blobs,
        );

        let view = uploader
            .execute(&user(Uuid::now_v7()), input(None))
            .await
            .unwrap();

        assert_eq!(view.content_type, "application/octet-stream");
    }

    #[tokio::test]
    async fn nothing_is_stored_unless_the_caller_may_upload_it() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let denied = upload(Arc::new(FakeAuthorizer::deny_all()), files.clone(), &blobs);
        let ada = Uuid::now_v7();

        let err = denied.execute(&user(ada), input(None)).await.unwrap_err();
        let anonymous = denied
            .execute(&Actor::anonymous(), input(None))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
        let listed = files
            .list_by_owner(OwnerId::from_uuid(ada), PageRequest::default())
            .await
            .unwrap();
        assert!(listed.items().is_empty());
        assert!(blobs.is_empty());
    }

    #[tokio::test]
    async fn names_and_content_types_are_checked() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(InMemoryFileRepository::default()),
            &blobs,
        );
        let ada = user(Uuid::now_v7());

        let name = uploader
            .execute(
                &ada,
                UploadFileInput {
                    name: "../secrets".to_owned(),
                    ..input(None)
                },
            )
            .await
            .unwrap_err();
        let content_type = uploader
            .execute(&ada, input(Some("not a type")))
            .await
            .unwrap_err();

        assert_eq!(name.code(), "files.invalid_name");
        assert_eq!(content_type.code(), "files.invalid_content_type");
        assert!(blobs.is_empty());
    }

    /// Can simulate a failure before saving or a lost reply after saving.
    #[derive(Default)]
    struct BrokenRepository {
        saved: Option<InMemoryFileRepository>,
    }

    #[async_trait]
    impl FileRepository for BrokenRepository {
        async fn insert(&self, file: &File) -> Result<(), AppError> {
            if let Some(saved) = &self.saved {
                saved.insert(file).await.unwrap();
                Err(AppError::internal("lost reply"))
            } else {
                Err(FileInsertNotSaved::app_error("database down"))
            }
        }

        async fn find_by_id(&self, _: FileId) -> Result<Option<File>, AppError> {
            Ok(None)
        }

        async fn list_by_owner(&self, _: OwnerId, _: PageRequest) -> Result<Page<File>, AppError> {
            Ok(Page::empty())
        }

        async fn delete(&self, _: FileId) -> Result<(), AppError> {
            Ok(())
        }

        async fn some_of_owner(&self, _: OwnerId, _: u32) -> Result<Vec<File>, AppError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn queues_cleanup_if_compensating_delete_fails() {
        use files_domain::BlobKey;
        struct CannotDelete;
        #[async_trait]
        impl BlobStore for CannotDelete {
            async fn put(&self, _: &BlobKey, _: Vec<u8>) -> Result<(), AppError> {
                Ok(())
            }
            async fn get(&self, _: &BlobKey) -> Result<Option<Vec<u8>>, AppError> {
                Ok(None)
            }
            async fn delete(&self, _: &BlobKey) -> Result<(), AppError> {
                Err(AppError::internal("unavailable"))
            }
        }
        let jobs = Arc::new(kernel::testing::FakeJobs::new());
        let uploader = UploadFile::new(
            Arc::new(Live),
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(BrokenRepository::default()),
            Arc::new(CannotDelete),
            jobs.clone(),
            Arc::new(clock()),
        );
        let err = uploader
            .execute(&user(Uuid::now_v7()), input(None))
            .await
            .unwrap_err();
        assert!(FileInsertNotSaved::is_reported_by(&err));
        assert_eq!(jobs.enqueued().len(), 1);
        assert_eq!(
            jobs.enqueued()[0].kind(),
            files_domain::jobs::DELETE_CONTENT
        );
    }

    #[tokio::test]
    async fn content_whose_record_is_not_saved_is_removed() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(BrokenRepository::default()),
            &blobs,
        );

        let err = uploader
            .execute(&user(Uuid::now_v7()), input(None))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "internal");
        assert!(blobs.is_empty());
    }

    #[tokio::test]
    async fn content_is_kept_when_the_insert_reply_is_lost() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let saved = InMemoryFileRepository::default();
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(BrokenRepository {
                saved: Some(saved.clone()),
            }),
            &blobs,
        );
        let owner = Uuid::now_v7();

        let err = uploader
            .execute(&user(owner), input(None))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "internal");
        let records = saved
            .list_by_owner(OwnerId::from_uuid(owner), PageRequest::default())
            .await
            .unwrap()
            .into_items();
        assert_eq!(records.len(), 1);
        assert_eq!(
            blobs.get(records[0].blob_key()).await.unwrap(),
            Some(b"hello".to_vec())
        );
    }
}
