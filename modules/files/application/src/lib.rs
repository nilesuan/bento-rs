//! Files use cases, one file each, the handlers of the module's jobs,
//! [`EraseOwnerFiles`], which erases a deleted user's files, and the
//! records of the files someone deleted from another user, for the audit
//! module.

mod change_records;
mod delete_content;
mod delete_file;
mod download_file;
mod erase_owner;
mod get_file;
mod list_files;
mod upload_file;
mod view;
mod whereabouts;

use std::sync::Arc;

use files_domain::{BlobStore, ChangeLog, FileRepository, jobs::DELETE_CONTENT};
use kernel::{Authorizer, ChangeRecords, Clock, JobHandler, JobKind, Jobs, UserEraser};

use crate::{change_records::Records, whereabouts::Whereabouts};

pub use delete_content::DeleteContent;
pub use delete_file::DeleteFile;
pub use download_file::DownloadFile;
pub use erase_owner::EraseOwnerFiles;
pub use files_domain::{Content, Pieces};
pub use get_file::GetFile;
pub use list_files::ListFiles;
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
    erase_owner_files: EraseOwnerFiles,
    changes: Arc<dyn ChangeLog>,
    whereabouts: Whereabouts,
}

impl FilesUseCases {
    /// `authorizer` decides what each caller may do: the access module's,
    /// in the server. `changes` reads the records that `files` saves with
    /// each deletion of someone else's file. `blobs` keeps the contents,
    /// wherever `framework` decided. `jobs` queues the module's jobs: the jobs
    /// module's, in the server.
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        files: Arc<dyn FileRepository>,
        changes: Arc<dyn ChangeLog>,
        blobs: Arc<dyn BlobStore>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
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
            delete_file: DeleteFile::new(authorizer, files.clone(), jobs.clone(), clock),
            delete_content: DeleteContent::new(blobs.clone()),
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
