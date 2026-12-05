use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use files_domain::{BlobKey, BlobStore};
use kernel::AppError;
use uuid::Uuid;

/// [`BlobStore`] in a directory of this machine: the content under each key
/// is a file in it, named after the key.
///
/// A write goes to a temporary file in the same directory, which is synced
/// to disk and then renamed over the key, so readers never see part of it;
/// on Unix the directory is synced too, so the rename survives a crash.
/// Temporary names start with `.`, which no key does. With more than one
/// instance of the server, the directory must be one they all share.
#[derive(Debug, Clone)]
pub struct LocalBlobStore {
    dir: PathBuf,
}

impl LocalBlobStore {
    /// Creates `dir` if it does not exist, so that a directory the server
    /// cannot use stops it at startup rather than at the first upload.
    pub fn new(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        let probe = dir.join(format!(".writable-{}.tmp", Uuid::now_v7()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        drop(file);
        std::fs::remove_file(probe)?;
        Ok(Self { dir })
    }

    fn path(&self, key: &BlobKey) -> PathBuf {
        self.dir.join(key.as_str())
    }
}

#[async_trait]
impl BlobStore for LocalBlobStore {
    async fn put(&self, key: &BlobKey, content: Vec<u8>) -> Result<(), AppError> {
        let dir = self.dir.clone();
        let path = self.path(key);
        let temporary = self.dir.join(format!(".{key}.{}.tmp", Uuid::now_v7()));
        // One blocking task for the whole write, instead of one per step.
        tokio::task::spawn_blocking(move || {
            let stored = write_synced(&temporary, &content)
                .and_then(|()| std::fs::rename(&temporary, &path));
            if stored.is_err() {
                // Best effort: the error that matters is the write's.
                let _ = std::fs::remove_file(&temporary);
            }
            stored?;
            sync_dir(&dir)
        })
        .await
        .map_err(AppError::internal)?
        .map_err(AppError::internal)
    }

    async fn get(&self, key: &BlobKey) -> Result<Option<Vec<u8>>, AppError> {
        match tokio::fs::read(self.path(key)).await {
            Ok(content) => Ok(Some(content)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(AppError::internal(err)),
        }
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        match tokio::fs::remove_file(self.path(key)).await {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(AppError::internal(err)),
            _ => Ok(()),
        }
    }
}

/// Writes `content` to a new file at `path`, and waits until it is on disk.
fn write_synced(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(content)?;
    file.sync_all()
}

/// Makes a rename in `dir` survive a crash. Only Unix can sync a directory.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
