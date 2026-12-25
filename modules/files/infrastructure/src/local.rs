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
///
/// On Unix, only root and the user that the server runs as can read the
/// files: an upload may be a private document, and no policy stops the
/// machine's other users. So instances that share the directory run as the
/// same user.
#[derive(Debug, Clone)]
pub struct LocalBlobStore {
    dir: PathBuf,
}

impl LocalBlobStore {
    /// Keeps files in `dir`, and touches nothing yet. Only the commands
    /// that store files call [`Self::check_writable`], which creates it: the
    /// others must run even where `dir` cannot be created or written, as in
    /// a read-only container.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Creates the directory if it is missing, for the server's user alone;
    /// one that exists keeps its mode. Then does what an upload does: writes
    /// a small file and waits until it is on disk, removes it, and syncs the
    /// directory. It fails where an upload would, such as on a read-only
    /// filesystem or in a directory it cannot read, so that a command that
    /// stores files can stop when it starts, rather than fail at each upload.
    ///
    /// The file is a new one, whose name starts with `.`, as no key's does:
    /// it never truncates or follows what is there, and only a file it made
    /// is removed.
    pub fn check_writable(&self) -> io::Result<()> {
        create_dir(&self.dir)?;
        let probe = self.dir.join(format!(".writable.{}.tmp", Uuid::now_v7()));
        let mut file = create_file(&probe)?;
        let written = file.write_all(b"bento").and_then(|()| file.sync_all());
        drop(file);
        let removed = std::fs::remove_file(&probe);
        // When the write failed, its error is the one that matters.
        written?;
        removed?;
        sync_dir(&self.dir)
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

/// Creates `dir` if it is missing, with the parents that are missing too. On
/// Unix, only the server's user can enter what it creates.
fn create_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(dir)
}

/// Creates a file to write at `path`, where there must be none yet. On Unix,
/// only the server's user can read it, from the start: with a mode set once
/// it is there, another user could open it before.
fn create_file(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.write(true).create_new(true).open(path)
}

/// Writes `content` to a new file at `path`, and waits until it is on disk.
fn write_synced(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file = create_file(path)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_store_touches_nothing_and_the_check_creates_its_directory() {
        let parent = tempfile::tempdir().expect("a temporary directory");
        let dir = parent.path().join("files");
        let store = LocalBlobStore::new(&dir);
        assert!(!dir.exists(), "new creates nothing");

        store.check_writable().expect("the directory can be made");
        assert!(dir.is_dir(), "the check creates the directory");
    }

    #[test]
    fn a_directory_that_can_be_written_passes_and_keeps_nothing() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let store = LocalBlobStore::new(dir.path());

        store
            .check_writable()
            .expect("the directory can be written");
        let left = std::fs::read_dir(dir.path())
            .expect("list the directory")
            .count();
        assert_eq!(left, 0, "the check removes its file");
    }

    /// The mode of what is at `path`, as `chmod` takes it.
    #[cfg(unix)]
    fn mode(path: &Path) -> String {
        use std::os::unix::fs::PermissionsExt;

        let metadata = std::fs::metadata(path).expect("something is there");
        format!("{:o}", metadata.permissions().mode() & 0o777)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_servers_user_can_read_what_is_stored() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let store = LocalBlobStore::new(dir.path());
        let key = BlobKey::parse("payslip").expect("a valid key");

        store
            .put(&key, b"private".to_vec())
            .await
            .expect("the content is stored");
        assert_eq!(mode(&dir.path().join("payslip")), "600");
    }

    #[cfg(unix)]
    #[test]
    fn only_the_servers_user_can_enter_the_directory_that_the_check_creates() {
        let above = tempfile::tempdir().expect("a temporary directory");
        let parent = above.path().join("data");
        let dir = parent.join("files");

        LocalBlobStore::new(&dir)
            .check_writable()
            .expect("the directory can be made");
        assert_eq!(mode(&dir), "700");
        assert_eq!(mode(&parent), "700", "a parent that was missing too");
    }

    /// Its mode may be how the server's own user gets in, as a member of
    /// the group that a volume belongs to.
    #[cfg(unix)]
    #[test]
    fn a_directory_that_exists_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("a temporary directory");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o775))
            .expect("set the directory's mode");

        LocalBlobStore::new(dir.path())
            .check_writable()
            .expect("the directory can be written");
        assert_eq!(mode(dir.path()), "775");
    }

    /// Checks `dir` with the given mode, back to `0o755` after. `None`
    /// where the process writes whatever the mode says, as root does:
    /// there, nothing can be shown.
    #[cfg(unix)]
    fn checked_with_mode(mode: u32) -> Option<io::Result<()>> {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("a temporary directory");
        let store = LocalBlobStore::new(dir.path());
        let set =
            |mode| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode));
        set(mode).expect("set the directory's mode");
        let privileged = std::fs::File::create(dir.path().join("root")).is_ok()
            && std::fs::File::open(dir.path()).is_ok();
        let checked = store.check_writable();
        set(0o755).expect("let the directory be removed");
        (!privileged).then_some(checked)
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_written_fails() {
        let Some(checked) = checked_with_mode(0o555) else {
            return;
        };
        let err = checked.expect_err("a read-only directory fails the check");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }

    /// An upload syncs the directory after its rename, which opens it for
    /// reading.
    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_read_fails() {
        let Some(checked) = checked_with_mode(0o333) else {
            return;
        };
        let err = checked.expect_err("a directory that cannot be read fails the check");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }
}
