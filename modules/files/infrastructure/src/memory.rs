use std::{
    collections::HashMap,
    sync::{Arc, PoisonError, RwLock},
};

use async_trait::async_trait;
use files_domain::{BlobKey, BlobStore, File, FileError, FileId, FileRepository, OwnerId};
use kernel::{AppError, Page, PageRequest};

/// [`FileRepository`] kept in memory, for tests and for running the server
/// without a database. Behaves like [`PgFileRepository`](crate::PgFileRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryFileRepository {
    files: Arc<RwLock<Vec<File>>>,
}

#[async_trait]
impl FileRepository for InMemoryFileRepository {
    async fn insert(&self, file: &File) -> Result<(), AppError> {
        let mut files = self.files.write().unwrap_or_else(PoisonError::into_inner);
        files.push(file.clone());
        Ok(())
    }

    async fn find_by_id(&self, id: FileId) -> Result<Option<File>, AppError> {
        let files = self.files.read().unwrap_or_else(PoisonError::into_inner);
        Ok(files.iter().find(|file| file.id() == id).cloned())
    }

    async fn list_by_owner(
        &self,
        owner_id: OwnerId,
        page: PageRequest,
    ) -> Result<Page<File>, AppError> {
        let files = self.files.read().unwrap_or_else(PoisonError::into_inner);
        let theirs = files.iter().filter(|file| file.owner_id() == owner_id);
        // Newest first, in Postgres's order. Only the page's files are
        // copied.
        Ok(page
            .read(theirs, |file| crate::postgres::sort_key(file))?
            .map(File::clone))
    }

    async fn delete(&self, id: FileId) -> Result<(), AppError> {
        let mut files = self.files.write().unwrap_or_else(PoisonError::into_inner);
        let index = files
            .iter()
            .position(|file| file.id() == id)
            .ok_or(FileError::NotFound)?;
        files.remove(index);
        Ok(())
    }

    async fn some_of_owner(&self, owner_id: OwnerId, limit: u32) -> Result<Vec<File>, AppError> {
        let files = self.files.read().unwrap_or_else(PoisonError::into_inner);
        Ok(files
            .iter()
            .filter(|file| file.owner_id() == owner_id)
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }
}

/// [`BlobStore`] kept in memory, for tests and for running the server
/// without storage. Contents are lost when the process exits.
#[derive(Debug, Clone, Default)]
pub struct InMemoryBlobStore {
    blobs: Arc<RwLock<HashMap<BlobKey, Vec<u8>>>>,
}

impl InMemoryBlobStore {
    /// Whether it holds no content at all.
    pub fn is_empty(&self) -> bool {
        self.blobs
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }
}

#[async_trait]
impl BlobStore for InMemoryBlobStore {
    async fn put(&self, key: &BlobKey, content: Vec<u8>) -> Result<(), AppError> {
        let mut blobs = self.blobs.write().unwrap_or_else(PoisonError::into_inner);
        blobs.insert(key.clone(), content);
        Ok(())
    }

    async fn get(&self, key: &BlobKey) -> Result<Option<Vec<u8>>, AppError> {
        let blobs = self.blobs.read().unwrap_or_else(PoisonError::into_inner);
        Ok(blobs.get(key).cloned())
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        let mut blobs = self.blobs.write().unwrap_or_else(PoisonError::into_inner);
        blobs.remove(key);
        Ok(())
    }
}
