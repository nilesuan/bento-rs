use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, Timestamp};

use crate::{BlobKey, Content, File, FileId, OwnerId};

/// Where file records are kept. Implemented in `files-infrastructure`.
#[async_trait]
pub trait FileRepository: Send + Sync {
    /// Inserts a file record. Use
    /// [`FileInsertNotSaved::app_error`](crate::FileInsertNotSaved::app_error)
    /// only when the adapter can guarantee the insert did not save the record.
    /// Other errors leave the outcome unknown; the caller must keep the
    /// blob because a saved record may already reference it.
    async fn insert(&self, file: &File) -> Result<(), AppError>;

    async fn find_by_id(&self, id: FileId) -> Result<Option<File>, AppError>;

    /// A page of an owner's files, newest first: by when they were
    /// uploaded, then by id ([`TimeAndId`](kernel::TimeAndId)).
    async fn list_by_owner(
        &self,
        owner_id: OwnerId,
        page: PageRequest,
    ) -> Result<Page<File>, AppError>;

    /// Deletes a file's record, and saves `change`, the record of the
    /// action that deleted it, if there is one, in the same transaction
    /// (ADR 0054). Fails with
    /// [`FileError::NotFound`](crate::FileError::NotFound), and saves
    /// nothing, if there is no record to delete.
    async fn delete(&self, id: FileId, change: Option<&Change>) -> Result<(), AppError>;

    /// Up to `limit` of the owner's files that were created at or before
    /// `until`, to the microsecond, in no set order, read from the writer:
    /// for erasing them, which must miss none that a replica has not seen
    /// yet. [`Timestamp::MAX`] finds any of them.
    async fn some_of_owner(
        &self,
        owner_id: OwnerId,
        until: Timestamp,
        limit: u32,
    ) -> Result<Vec<File>, AppError>;
}

/// The records of the files that someone deleted from another user
/// (ADR 0054). Read only: nothing changes or deletes a record.
#[async_trait]
pub trait ChangeLog: Send + Sync {
    /// The changes that `filter` lists, the newest first, a page at a time.
    /// May lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError>;
}

/// Where file contents are kept: in a directory, in an S3 bucket, or in
/// memory. Implemented in `files-infrastructure`; `framework` picks one, from
/// `FILES_STORAGE`.
///
/// Every implementation passes the same contract
/// (`files-infrastructure/tests/contract.rs`), so any of them can replace
/// another. But for the one that keeps contents in memory, none holds more
/// than 10 MiB of one at a time, however large it is.
#[async_trait]
pub trait BlobStore: Send + Sync {
    /// Stores `content` under `key`, replacing what was there. Readers see
    /// the old content or the new, never part of either.
    ///
    /// Fails as `content` does, when that breaks off or has another size than
    /// it said, and leaves what was there. If it fails in another way, or its
    /// future is dropped before the end, it has stored nothing, or all of it.
    async fn put(&self, key: &BlobKey, content: Content) -> Result<(), AppError>;

    /// What is stored under `key`, if anything, to be read a piece at a time.
    /// If the key gets another content meanwhile, or none, reading goes on
    /// with this one, or fails.
    async fn get(&self, key: &BlobKey) -> Result<Option<Content>, AppError>;

    /// Removes what is stored under `key`. Removing a missing key succeeds.
    async fn delete(&self, key: &BlobKey) -> Result<(), AppError>;
}
