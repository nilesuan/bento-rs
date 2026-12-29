use std::sync::Arc;

use files_domain::{BlobKey, BlobStore, FileRepository};
use kernel::AppError;

/// How many contents of the store it looks at: a page of its list.
const LOOKS_AT: u32 = 1000;

/// Says, while the module is off, whether the blob store is the one that its
/// files are in (ADR 0170).
///
/// Whoever turned the module off may have dropped its settings too. A server
/// without them looks in another place, where every content seems to be gone
/// already. So whatever removes a content asks here first, fails there, and in
/// the end waits for an admin, rather than leave a deleted user's file behind
/// with nothing that names it.
#[derive(Clone)]
pub(crate) struct Whereabouts {
    files: Arc<dyn FileRepository>,
    blobs: Arc<dyn BlobStore>,
}

impl Whereabouts {
    pub fn new(files: Arc<dyn FileRepository>, blobs: Arc<dyn BlobStore>) -> Self {
        Self { files, blobs }
    }

    /// Succeeds where the store holds the content under `key`, or else that
    /// of any file that still has a record, among the first 1,000 that it
    /// lists: the content under `key` is then gone already.
    pub async fn check(&self, key: &BlobKey) -> Result<(), AppError> {
        if self.blobs.get(key).await?.is_some() {
            return Ok(());
        }
        let first = self.blobs.list(None, LOOKS_AT).await?;
        let keys: Vec<BlobKey> = first.into_iter().map(|blob| blob.key).collect();
        if !self.files.existing_keys(&keys).await?.is_empty() {
            return Ok(());
        }
        Err(AppError::internal(format!(
            "nothing is stored under {key} where this server looks, nor any other file's \
             content: the files module is off, and the settings of its storage may have changed \
             since it was on. Set them as they were, and start this process again. If the \
             contents are gone for good, turn the module on, and the job ends without them"
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::ErrorKind;
    use uuid::Uuid;

    use super::*;
    use crate::testing::stored_file;

    /// Whether the store passes for the right one, to whoever looks for a
    /// content that it does not hold.
    async fn passes(files: &InMemoryFileRepository, blobs: &InMemoryBlobStore) -> bool {
        let whereabouts = Whereabouts::new(Arc::new(files.clone()), Arc::new(blobs.clone()));
        let gone = BlobKey::parse("0190c7a2-0000-7000-8000-000000000000").unwrap();
        let Err(err) = whereabouts.check(&gone).await else {
            return true;
        };
        assert_eq!(err.kind(), ErrorKind::Internal, "it is tried again");
        let why = err.source().expect("a reason").to_string();
        assert!(why.contains(&gone.to_string()), "{why}");
        false
    }

    #[tokio::test]
    async fn the_right_store_holds_the_content_of_a_file_that_has_a_record() {
        let files = InMemoryFileRepository::default();
        let (blobs, elsewhere) = (InMemoryBlobStore::default(), InMemoryBlobStore::default());
        stored_file(&files, &blobs, Uuid::now_v7()).await;

        assert!(passes(&files, &blobs).await);
        assert!(!passes(&files, &elsewhere).await, "it is empty");
        // As where another deployment keeps its files.
        stored_file(
            &InMemoryFileRepository::default(),
            &elsewhere,
            Uuid::now_v7(),
        )
        .await;
        assert!(!passes(&files, &elsewhere).await);
    }

    /// The last file of all has no record any more once its content goes.
    #[tokio::test]
    async fn a_store_that_holds_the_content_itself_is_the_right_one() {
        let blobs = InMemoryBlobStore::default();
        let last = stored_file(&InMemoryFileRepository::default(), &blobs, Uuid::now_v7()).await;
        let no_records = Arc::new(InMemoryFileRepository::default());

        let whereabouts = Whereabouts::new(no_records, Arc::new(blobs));

        assert!(whereabouts.check(last.blob_key()).await.is_ok());
    }
}
