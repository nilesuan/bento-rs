use std::sync::Arc;

use files_domain::{BlobKey, BlobStore, FileRepository, OwnerId};
use kernel::AppError;

/// How many of the newest files it looks for in the store.
const LOOKS_FOR: u32 = 10;

/// How many contents of the store it looks at after that: a page of its list.
const LOOKS_AT: u32 = 1000;

/// Tells, while the module is off, whether the blob store is the one that its
/// files are in (ADR 0170).
///
/// Whoever turned the module off may have dropped its settings too. A server
/// without them looks in another place, where every content seems to be gone
/// already. So whatever removes a content asks here first, and fails where
/// the store is another one, rather than leave a deleted user's file behind
/// with nothing that names it.
#[derive(Clone)]
pub(crate) struct Whereabouts {
    files: Arc<dyn FileRepository>,
    blobs: Arc<dyn BlobStore>,
}

/// What the store is, to whoever looks for a content in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Store {
    /// The one that the files are in. If it does not hold the content, that
    /// is gone.
    Right,
    /// Another one, or one that has lost what it held: other files have
    /// records, and it holds none of theirs.
    Another,
    /// Either: it holds nothing that is known, and no other file is left to
    /// tell by. It may just have given its last content away.
    Unknown,
}

impl Whereabouts {
    pub fn new(files: Arc<dyn FileRepository>, blobs: Arc<dyn BlobStore>) -> Self {
        Self { files, blobs }
    }

    /// Looks for the content under `key`, and then for that of any file that
    /// has a record: for those of the newest 10, and then among the first
    /// 1,000 that the store lists, which are the oldest. Neither would do
    /// alone: the first may all be contents that no record names any more,
    /// and a store that was put back from a backup lacks the newest. It
    /// counts as other files those that are not `owner`'s, where one is
    /// given: a job that deletes the last ones may have removed their
    /// contents already.
    pub async fn look(&self, key: &BlobKey, owner: Option<OwnerId>) -> Result<Store, AppError> {
        let newest = self.files.newest_besides(None, LOOKS_FOR).await?;
        let mut unread = None;
        for known in std::iter::once(key).chain(&newest) {
            match self.blobs.get(known).await {
                Ok(Some(_)) => return Ok(Store::Right),
                Ok(None) => {}
                // It may still be listed, and removed.
                Err(err) => unread = Some(err),
            }
        }
        let page = self.blobs.list(None, LOOKS_AT).await?;
        let listed: Vec<BlobKey> = page.into_iter().map(|blob| blob.key).collect();
        if listed.contains(key) || !self.files.existing_keys(&listed).await?.is_empty() {
            return Ok(Store::Right);
        }
        if let Some(err) = unread {
            return Err(err);
        }
        let others = self.files.newest_besides(owner, 1).await?;
        Ok(if others.is_empty() {
            Store::Unknown
        } else {
            Store::Another
        })
    }
}

/// Why nothing is removed: the content under `key` is not there, and the
/// store may be another one than it is in.
pub(crate) fn not_there(key: &BlobKey) -> AppError {
    AppError::internal(format!(
        "nothing is stored under {key} where this server looks, nor any other file's content: \
         the files module is off, and the settings of its storage may have changed since it was \
         on. Set them as they were, and start this process again. If the contents are gone for \
         good, turn the module on, and the job ends without them"
    ))
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use files_domain::{Content, File, StoredBlob};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::ErrorKind;
    use uuid::Uuid;

    use super::*;
    use crate::testing::stored_file;

    /// What the store is, to whoever looks there for `file`'s content.
    async fn seen_from(
        files: &InMemoryFileRepository,
        blobs: impl BlobStore + 'static,
        file: &File,
        owner: Option<OwnerId>,
    ) -> Result<Store, AppError> {
        Whereabouts::new(Arc::new(files.clone()), Arc::new(blobs))
            .look(file.blob_key(), owner)
            .await
    }

    /// A file whose record is gone, as when the job that removes its content
    /// runs.
    async fn deleted_file(blobs: &InMemoryBlobStore) -> File {
        stored_file(&InMemoryFileRepository::default(), blobs, Uuid::now_v7()).await
    }

    #[tokio::test]
    async fn the_store_is_the_right_one_where_it_holds_a_content_that_is_known() {
        let (files, no_files) = (
            InMemoryFileRepository::default(),
            InMemoryFileRepository::default(),
        );
        let blobs = InMemoryBlobStore::default();
        stored_file(&files, &blobs, Uuid::now_v7()).await;
        let deleted = deleted_file(&blobs).await;

        let its_own = seen_from(&no_files, blobs.clone(), &deleted, None).await;
        blobs.delete(deleted.blob_key()).await.unwrap();
        let that_of_another = seen_from(&files, blobs, &deleted, None).await;

        assert_eq!(its_own.unwrap(), Store::Right);
        assert_eq!(that_of_another.unwrap(), Store::Right);
    }

    #[tokio::test]
    async fn the_store_is_another_one_where_it_holds_no_content_of_the_files_that_are_left() {
        let files = InMemoryFileRepository::default();
        let (blobs, elsewhere) = (InMemoryBlobStore::default(), InMemoryBlobStore::default());
        let ada = Uuid::now_v7();
        let hers = stored_file(&files, &blobs, ada).await;
        let her = Some(OwnerId::from_uuid(ada));
        // As where another deployment keeps its files.
        deleted_file(&elsewhere).await;

        let counting_hers = seen_from(&files, elsewhere.clone(), &hers, None).await;
        let but_hers = seen_from(&files, elsewhere.clone(), &hers, her).await;
        stored_file(&files, &blobs, Uuid::now_v7()).await;
        let with_his = seen_from(&files, elsewhere, &hers, her).await;

        assert_eq!(counting_hers.unwrap(), Store::Another);
        assert_eq!(but_hers.unwrap(), Store::Unknown, "nothing else to go by");
        assert_eq!(with_his.unwrap(), Store::Another);
    }

    /// As where the removals of contents failed for long, and left more than
    /// a page of them: their files were the oldest.
    #[tokio::test]
    async fn the_right_store_is_known_by_its_newest_files_whatever_it_lists_first() {
        let files = InMemoryFileRepository::default();
        let (blobs, elsewhere) = (InMemoryBlobStore::default(), InMemoryBlobStore::default());
        for _ in 0..LOOKS_AT {
            deleted_file(&blobs).await;
            deleted_file(&elsewhere).await;
        }
        let ada = Uuid::now_v7();
        stored_file(&files, &blobs, ada).await;
        // One of hers whose content is gone, and its record not yet.
        let lost = InMemoryBlobStore::default();
        let hers = stored_file(&files, &lost, ada).await;

        let seen = seen_from(&files, blobs.clone(), &hers, None).await;
        let but_hers = seen_from(&files, blobs, &hers, Some(OwnerId::from_uuid(ada))).await;
        let another = seen_from(&files, elsewhere, &hers, None).await;

        assert_eq!(seen.unwrap(), Store::Right);
        assert_eq!(but_hers.unwrap(), Store::Right, "her other file shows it");
        assert_eq!(another.unwrap(), Store::Another);
    }

    /// As one that was put back from a backup older than the records.
    #[tokio::test]
    async fn the_right_store_is_known_by_what_it_lists_where_it_lacks_the_newest_files() {
        let files = InMemoryFileRepository::default();
        let (blobs, lost) = (InMemoryBlobStore::default(), InMemoryBlobStore::default());
        stored_file(&files, &blobs, Uuid::now_v7()).await;
        for _ in 0..LOOKS_FOR {
            stored_file(&files, &lost, Uuid::now_v7()).await;
        }
        let deleted = deleted_file(&lost).await;

        let seen = seen_from(&files, blobs, &deleted, None).await;

        assert_eq!(seen.unwrap(), Store::Right);
    }

    /// A store of which the server may list and remove the contents, but not
    /// read them: such as files that root has put back from a backup.
    struct Unreadable(InMemoryBlobStore);

    #[async_trait]
    impl BlobStore for Unreadable {
        async fn put(&self, key: &BlobKey, content: Content) -> Result<(), AppError> {
            self.0.put(key, content).await
        }

        async fn get(&self, _: &BlobKey) -> Result<Option<Content>, AppError> {
            Err(AppError::internal("permission denied"))
        }

        async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
            self.0.delete(key).await
        }

        async fn list(
            &self,
            after: Option<&BlobKey>,
            limit: u32,
        ) -> Result<Vec<StoredBlob>, AppError> {
            self.0.list(after, limit).await
        }
    }

    #[tokio::test]
    async fn a_content_that_cannot_be_read_is_there_if_it_is_listed() {
        let (files, no_files) = (
            InMemoryFileRepository::default(),
            InMemoryFileRepository::default(),
        );
        let blobs = InMemoryBlobStore::default();
        let deleted = deleted_file(&blobs).await;

        let listed = seen_from(&no_files, Unreadable(blobs.clone()), &deleted, None).await;
        blobs.delete(deleted.blob_key()).await.unwrap();
        let not_listed = seen_from(&no_files, Unreadable(blobs.clone()), &deleted, None).await;
        stored_file(&files, &blobs, Uuid::now_v7()).await;
        let that_of_another = seen_from(&files, Unreadable(blobs), &deleted, None).await;

        assert_eq!(listed.unwrap(), Store::Right);
        assert_eq!(that_of_another.unwrap(), Store::Right);
        let err = not_listed.unwrap_err();
        assert_eq!(
            err.kind(),
            ErrorKind::Internal,
            "it may be there: ask again"
        );
    }
}
