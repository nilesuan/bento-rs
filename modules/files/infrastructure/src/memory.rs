use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet},
    fmt,
    ops::Bound,
    sync::{Arc, PoisonError, RwLock},
};

use async_trait::async_trait;
use bytes::Bytes;
use files_domain::{
    BlobKey, BlobStore, ChangeLog, Content, File, FileError, FileId, FileRepository, FileToErase,
    OwnerId, StoredBlob,
};
use kernel::{AppError, Change, ChangeFilter, Clock, Page, PageRequest, SystemClock, Timestamp};
use platform::tenants::Apart;

/// [`FileRepository`] and [`ChangeLog`] kept in memory, for tests and for
/// running the server without a database. Behaves like
/// [`PgFileRepository`](crate::PgFileRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryFileRepository {
    /// The files, and the records of those deleted by someone other than
    /// their owner, in one lock, so that a deletion and its record are
    /// saved together; and apart for each tenant.
    state: Arc<Apart<RwLock<State>>>,
}

#[derive(Debug, Default)]
struct State {
    files: Vec<File>,
    changes: Vec<Change>,
}

#[async_trait]
impl FileRepository for InMemoryFileRepository {
    async fn insert(&self, file: &File) -> Result<(), AppError> {
        let state = self.state.own();
        let mut state = state.write().unwrap_or_else(PoisonError::into_inner);
        state.files.push(file.clone());
        Ok(())
    }

    async fn find_by_id(&self, id: FileId) -> Result<Option<File>, AppError> {
        let state = self.state.own();
        let state = state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.files.iter().find(|file| file.id() == id).cloned())
    }

    async fn list_by_owner(
        &self,
        owner_id: OwnerId,
        page: PageRequest,
    ) -> Result<Page<File>, AppError> {
        let state = self.state.own();
        let state = state.read().unwrap_or_else(PoisonError::into_inner);
        let theirs = state
            .files
            .iter()
            .filter(|file| file.owner_id() == owner_id);
        // Newest first, in Postgres's order. Only the page's files are
        // copied.
        Ok(page
            .read(theirs, |file| crate::postgres::sort_key(file))?
            .map(File::clone))
    }

    async fn delete(&self, id: FileId, change: Option<&Change>) -> Result<(), AppError> {
        let state = self.state.own();
        let mut state = state.write().unwrap_or_else(PoisonError::into_inner);
        let State { files, changes } = &mut *state;
        let index = files
            .iter()
            .position(|file| file.id() == id)
            .ok_or(FileError::NotFound)?;
        if let Some(change) = change {
            // Refused before anything changes, as Postgres refuses the
            // record and rolls the deletion back with it.
            if changes.iter().any(|existing| existing.id == change.id) {
                return Err(AppError::internal(format!(
                    "a change with id {} exists",
                    change.id
                )));
            }
            changes.push(change.clone());
        }
        files.remove(index);
        Ok(())
    }

    async fn some_of_owner(
        &self,
        owner_id: OwnerId,
        until: Timestamp,
        limit: u32,
    ) -> Result<Vec<FileToErase>, AppError> {
        // To the microsecond, as Postgres keeps both.
        let until = until.trunc_subsecs(6);
        let state = self.state.own();
        let state = state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state
            .files
            .iter()
            .filter(|file| {
                file.owner_id() == owner_id && file.created_at().trunc_subsecs(6) <= until
            })
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .map(FileToErase::from)
            .collect())
    }

    async fn existing_keys(&self, keys: &[BlobKey]) -> Result<Vec<BlobKey>, AppError> {
        let named: HashSet<BlobKey> = self
            .everybodys()
            .into_iter()
            .map(|(_, blob_key)| blob_key)
            .collect();
        let keys = keys.iter().filter(|key| named.contains(key));
        Ok(keys.cloned().collect())
    }

    async fn newest_keys(&self, limit: u32) -> Result<Vec<BlobKey>, AppError> {
        let mut newest = self.everybodys();
        newest.sort_by_key(|(id, _)| Reverse(id.as_uuid()));
        newest.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(newest.into_iter().map(|(_, blob_key)| blob_key).collect())
    }
}

impl InMemoryFileRepository {
    /// Each file's id and where its contents are, whosever it is: the contents
    /// of everybody are in one store.
    fn everybodys(&self) -> Vec<(FileId, BlobKey)> {
        let mut found = Vec::new();
        for (_, state) in self.state.across_tenants() {
            let state = state.read().unwrap_or_else(PoisonError::into_inner);
            let files = state.files.iter();
            found.extend(files.map(|file| (file.id(), file.blob_key().clone())));
        }
        found
    }
}

#[async_trait]
impl ChangeLog for InMemoryFileRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let state = self.state.own();
        let state = state.read().unwrap_or_else(PoisonError::into_inner);
        let changes = state
            .changes
            .iter()
            .filter(|change| filter.matches(change))
            .cloned();
        page.read(changes, Change::sort_key)
    }
}

/// [`BlobStore`] kept in memory, for tests and for running the server
/// without storage. Contents are lost when the process exits.
#[derive(Clone)]
pub struct InMemoryBlobStore {
    blobs: Arc<RwLock<BTreeMap<BlobKey, Stored>>>,
    /// When each content is stored.
    clock: Arc<dyn Clock>,
}

#[derive(Debug)]
struct Stored {
    content: Bytes,
    at: Timestamp,
}

impl InMemoryBlobStore {
    /// A store whose [`list`](BlobStore::list) says that each content was
    /// stored at `clock`'s time, where by default it says the system's.
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            blobs: Arc::default(),
            clock,
        }
    }

    /// How many contents it holds.
    pub fn len(&self) -> usize {
        self.blobs
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Whether it holds no content at all.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for InMemoryBlobStore {
    fn default() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }
}

impl fmt::Debug for InMemoryBlobStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryBlobStore")
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl BlobStore for InMemoryBlobStore {
    async fn put(&self, key: &BlobKey, content: Content) -> Result<(), AppError> {
        let content = content.collect().await?.into();
        let stored = Stored {
            content,
            at: self.clock.now(),
        };
        let mut blobs = self.blobs.write().unwrap_or_else(PoisonError::into_inner);
        blobs.insert(key.clone(), stored);
        Ok(())
    }

    async fn get(&self, key: &BlobKey) -> Result<Option<Content>, AppError> {
        let blobs = self.blobs.read().unwrap_or_else(PoisonError::into_inner);
        Ok(blobs
            .get(key)
            .map(|stored| Content::from(stored.content.clone())))
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        let mut blobs = self.blobs.write().unwrap_or_else(PoisonError::into_inner);
        blobs.remove(key);
        Ok(())
    }

    async fn list(&self, after: Option<&BlobKey>, limit: u32) -> Result<Vec<StoredBlob>, AppError> {
        let from = after.map_or(Bound::Unbounded, Bound::Excluded);
        let blobs = self.blobs.read().unwrap_or_else(PoisonError::into_inner);
        Ok(blobs
            .range::<BlobKey, _>((from, Bound::Unbounded))
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .map(|(key, stored)| StoredBlob {
                key: key.clone(),
                stored_at: stored.at,
            })
            .collect())
    }
}
