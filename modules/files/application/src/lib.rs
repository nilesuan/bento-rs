//! Files use cases, one file each, the handlers of the module's jobs,
//! [`EraseOwnerFiles`], which erases a deleted user's files,
//! [`SweepUnusedContent`], the daily sweep of the contents that no record
//! names, and the records of the files someone deleted from another user,
//! for the audit module.

mod change_records;
mod delete_content;
mod delete_file;
mod download_file;
mod erase_owner;
mod get_file;
mod list_files;
mod sweep_unused_content;
mod upload_file;
mod view;
mod whereabouts;

use std::sync::Arc;

use files_domain::{
    BlobStore, ChangeLog, FileRepository,
    jobs::{DELETE_CONTENT, SWEEP_UNUSED_CONTENT},
};
use kernel::{
    Authorizer, ChangeRecords, Clock, FeatureFlags, JobHandler, JobKind, Jobs, TimeDelta,
    UserEraser,
};

use crate::{change_records::Records, whereabouts::Whereabouts};

pub use delete_content::DeleteContent;
pub use delete_file::DeleteFile;
pub use download_file::DownloadFile;
pub use erase_owner::EraseOwnerFiles;
pub use files_domain::{Content, Pieces};
pub use get_file::GetFile;
pub use list_files::ListFiles;
pub use sweep_unused_content::{PAGE, REMOVALS, SweepUnusedContent};
pub use upload_file::{MOST_OF_UNKNOWN_SIZE, UploadContent, UploadFile, UploadFileInput};
pub use view::{FileContent, FileView};

/// Every files use case, cloned into each transport (REST, GraphQL), and
/// the handlers of the module's jobs.
#[derive(Clone)]
pub struct FilesUseCases {
    pub upload_file: UploadFile,
    pub get_file: GetFile,
    pub download_file: DownloadFile,
    pub list_files: ListFiles,
    pub delete_file: DeleteFile,
    pub delete_content: DeleteContent,
    /// The daily sweep of the contents that no record names: the
    /// retention sweeper queues each day's pass with it.
    pub sweep_unused_content: SweepUnusedContent,
    erase_owner_files: EraseOwnerFiles,
    changes: Arc<dyn ChangeLog>,
    whereabouts: Whereabouts,
}

impl FilesUseCases {
    /// `authorizer` decides what each caller may do: the access module's,
    /// in the server. `changes` reads the records that `files` saves with
    /// each deletion of someone else's file. `blobs` keeps the contents,
    /// wherever `framework` decided. `jobs` queues the module's jobs: the jobs
    /// module's, in the server. `features` says whether the module's
    /// features are on: the features module's, in the server. A content that
    /// no record names is young for `sweep_grace` after the store took it,
    /// and the daily sweep leaves it until then: longer than an upload can
    /// take (ADR 0164).
    // One argument for each port, and the grace period, which `framework`
    // names.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        files: Arc<dyn FileRepository>,
        changes: Arc<dyn ChangeLog>,
        blobs: Arc<dyn BlobStore>,
        jobs: Arc<dyn Jobs>,
        features: Arc<dyn FeatureFlags>,
        clock: Arc<dyn Clock>,
        sweep_grace: TimeDelta,
    ) -> Self {
        Self {
            upload_file: UploadFile::new(
                authorizer.clone(),
                files.clone(),
                blobs.clone(),
                jobs.clone(),
                clock.clone(),
            ),
            get_file: GetFile::new(authorizer.clone(), files.clone()),
            download_file: DownloadFile::new(authorizer.clone(), files.clone(), blobs.clone()),
            list_files: ListFiles::new(authorizer.clone(), files.clone()),
            delete_file: DeleteFile::new(authorizer, files.clone(), jobs.clone(), clock.clone()),
            delete_content: DeleteContent::new(blobs.clone()),
            sweep_unused_content: SweepUnusedContent::new(
                files.clone(),
                blobs.clone(),
                jobs.clone(),
                features,
                clock,
                sweep_grace,
            ),
            erase_owner_files: EraseOwnerFiles::new(files.clone(), jobs),
            changes,
            whereabouts: Whereabouts::new(files, blobs),
        }
    }

    /// The same, for a module that is off, of which only the jobs, the eraser
    /// and the records of changes are used. Its settings may no longer say
    /// where the files are (ADR 0170): the erasure of a user then fails, and
    /// leaves their files, until it finds files there.
    #[must_use]
    pub fn while_off(self) -> Self {
        let whereabouts = &self.whereabouts;
        Self {
            delete_content: self.delete_content.while_off(whereabouts.clone()),
            erase_owner_files: self.erase_owner_files.while_off(whereabouts.clone()),
            ..self
        }
    }

    /// The records of the files that someone deleted from another user:
    /// `framework` gives them to the audit module, for admins' one list of
    /// changes (ADR 0047). The module has no list of its own.
    pub fn change_records(&self) -> Arc<dyn ChangeRecords> {
        Arc::new(Records(self.changes.clone()))
    }

    /// The handler of each kind of job the module runs, as
    /// `files_domain::jobs::JOBS` lists them: `framework` gives them to the
    /// worker.
    pub fn job_handlers(&self) -> Vec<(JobKind, Arc<dyn JobHandler>)> {
        vec![
            (DELETE_CONTENT, Arc::new(self.delete_content.clone())),
            (
                files_domain::jobs::ERASE_OWNER_FILES_UNTIL,
                Arc::new(self.erase_owner_files.clone()),
            ),
            (
                files_domain::jobs::ERASE_OWNER_FILES,
                Arc::new(self.erase_owner_files.clone()),
            ),
            (
                SWEEP_UNUSED_CONTENT,
                Arc::new(self.sweep_unused_content.clone()),
            ),
        ]
    }

    /// What erases a deleted user's data in the module: `framework` gives it
    /// to the users module (ADR 0042).
    pub fn user_eraser(&self) -> Arc<dyn UserEraser> {
        Arc::new(self.erase_owner_files.clone())
    }
}

/// Test doubles shared by the use-case tests. Authorization is faked with
/// `kernel::testing::FakeAuthorizer`: these tests check which question a
/// use case asks and what it does with each answer. What the real policies
/// allow is tested end to end, in `server/tests/api/`.
#[cfg(test)]
mod testing {
    use files_domain::{BlobStore, ContentType, File, FileName, FileRepository, OwnerId};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{Actor, FixedClock, Timestamp};
    use uuid::Uuid;

    pub fn clock() -> FixedClock {
        FixedClock(Timestamp::from_timestamp(1_767_225_600, 0).unwrap())
    }

    /// A signed-in user.
    pub fn user(id: Uuid) -> Actor {
        Actor::user(id)
    }

    /// A file of `owner`, record and content already stored.
    pub async fn stored_file(
        files: &InMemoryFileRepository,
        blobs: &InMemoryBlobStore,
        owner: Uuid,
    ) -> File {
        let file = File::upload(
            OwnerId::from_uuid(owner),
            FileName::parse("notes.txt").unwrap(),
            ContentType::parse("text/plain").unwrap(),
            5,
            clock().0,
        );
        let content = b"hello".to_vec();
        blobs.put(file.blob_key(), content.into()).await.unwrap();
        files.insert(&file).await.unwrap();
        file
    }

    /// The content that is stored for `file`.
    pub async fn stored_content(blobs: &InMemoryBlobStore, file: &File) -> Vec<u8> {
        let content = blobs.get(file.blob_key()).await.unwrap();
        content.expect("a content").collect().await.unwrap()
    }
}

#[cfg(test)]
mod tests {
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{
        Author, ErasedUser, Job,
        testing::{FakeAuthorizer, FakeFeatures, FakeJobs},
    };
    use uuid::Uuid;

    use super::*;
    use crate::testing::{clock, stored_file};

    /// The module's own, as `framework` builds it with a store that holds
    /// nothing, and another one where the files are.
    #[tokio::test]
    async fn once_off_what_removes_a_deleted_users_files_fails_in_another_store() {
        let (files, blobs) = (
            Arc::new(InMemoryFileRepository::default()),
            InMemoryBlobStore::default(),
        );
        let ada = Uuid::now_v7();
        let hers = stored_file(&files, &blobs, ada).await;
        stored_file(&files, &blobs, Uuid::now_v7()).await;
        let erased = ErasedUser {
            id: ada,
            email: "ada@example.com".to_owned(),
            until: clock().0 + TimeDelta::days(1),
            deleted_by: Author::System,
        };
        let removal = delete_content::removal_of(hers.blob_key()).unwrap();
        let (kind, payload) = (removal.kind(), removal.payload());
        let removal = Job::new(Uuid::now_v7(), kind, payload, 1, clock().0);
        let module = FilesUseCases::new(
            Arc::new(FakeAuthorizer::allow_all()),
            files.clone(),
            files.clone(),
            Arc::new(InMemoryBlobStore::default()),
            Arc::new(FakeJobs::new()),
            Arc::new(FakeFeatures::off()),
            Arc::new(clock()),
            TimeDelta::days(1),
        );
        let remove = async |module: &FilesUseCases| {
            let handlers = module.job_handlers();
            let handler = handlers.iter().find(|(handles, _)| *handles == kind);
            handler.expect("one for it").1.handle(&removal).await
        };

        let off = module.clone().while_off();
        assert!(off.user_eraser().erase_user(&erased).await.is_err());
        assert!(remove(&off).await.is_err());
        let left = files.find_by_id(hers.id()).await.unwrap();
        assert!(left.is_some(), "its record names the content");

        // On, its settings say where the files are.
        module.user_eraser().erase_user(&erased).await.unwrap();
        remove(&module).await.unwrap();
        assert_eq!(files.find_by_id(hers.id()).await.unwrap(), None);
    }
}
