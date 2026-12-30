use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, Timestamp};

use crate::{BlobKey, Content, File, FileId, FileToErase, OwnerId};

/// Where file records are kept. Implemented in `files-infrastructure`.
#[async_trait]
pub trait FileRepository: Send + Sync {
    /// Inserts a file record. Use
    /// [`FileInsertNotSaved::app_error`](crate::FileInsertNotSaved::app_error)
    /// only when the adapter can guarantee the insert did not save the record.
    /// Other errors leave the outcome unknown; the caller must keep the
    /// blob because a saved record may already reference it.
    async fn insert(&self, file: &File) -> Result<(), AppError>;

    /// The file with this id. Fails where its record is broken, such as one
    /// whose name does not open (ADR 0184): it is not served.
    async fn find_by_id(&self, id: FileId) -> Result<Option<File>, AppError>;

    /// A page of an owner's files, newest first: by when they were
    /// uploaded, then by id ([`TimeAndId`](kernel::TimeAndId)). One whose
    /// record is broken is left out, with others in its place, and logged.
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
    /// yet, nor one whose record is broken. [`Timestamp::MAX`] finds any of
    /// them.
    async fn some_of_owner(
        &self,
        owner_id: OwnerId,
        until: Timestamp,
        limit: u32,
    ) -> Result<Vec<FileToErase>, AppError>;

    /// Which of `keys` a file record names, in no set order, read from the
    /// writer: whoever removes the content of the others must not miss a
    /// record that a replica has not seen yet (ADR 0164). For a page of
    /// [`BlobStore::list`], 1,000 keys at most.
    async fn existing_keys(&self, keys: &[BlobKey]) -> Result<Vec<BlobKey>, AppError>;

    /// The keys of up to `limit` files, the newest first, read from the
    /// writer: while the module is off, a store that holds none of the files'
    /// contents is another one than they are in (ADR 0170).
    async fn newest_keys(&self, limit: u32) -> Result<Vec<BlobKey>, AppError>;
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

    /// Up to `limit` of the contents that it holds whose keys come after
    /// `after`, or from the first where that is `None`, in the order of
    /// their keys, with when each was stored (ADR 0164). The next page is the
    /// one after the last key of this one, and an empty page is the end: one
    /// may hold fewer than `limit` though more come after it, such as when a
    /// content was removed as it was read. Names in the store that are not
    /// keys, such as the temporary files of a write to a directory, are left
    /// out. A content that is stored or removed while the pages are read may
    /// be in them or not. A name that the store cannot read at all may fail
    /// the listing.
    async fn list(&self, after: Option<&BlobKey>, limit: u32) -> Result<Vec<StoredBlob>, AppError>;
}

/// A content that a [`BlobStore`] holds, as [`BlobStore::list`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBlob {
    pub key: BlobKey,
    /// When it was stored, by the store's own clock: no later than when it
    /// could first be read, and, for one that went up in parts, as a large
    /// content does to S3, when its upload began.
    pub stored_at: Timestamp,
}
