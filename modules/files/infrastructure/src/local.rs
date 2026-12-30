use std::{
    collections::BinaryHeap,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use bytes::Bytes;
use files_domain::{BlobKey, BlobStore, Content, Pieces, StoredBlob};
use kernel::{AppError, Timestamp};
use tokio::runtime::Handle;
use uuid::Uuid;

/// The most bytes read at a time.
const PIECE: u64 = 64 * 1024;

/// [`BlobStore`] in a directory of this machine: the content under each key
/// is a file in it, named after the key.
///
/// A write goes to a temporary file in the same directory, piece by piece,
/// which is synced to disk and then renamed over the key, so readers never
/// see part of it; on Unix the directory is synced too, so the rename
/// survives a crash. A write that fails, or is given up on, removes that
/// file. Temporary names start with `.`, which no key does. With more than one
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
    async fn put(&self, key: &BlobKey, mut content: Content) -> Result<(), AppError> {
        let path = self.dir.join(format!(".{key}.{}.tmp", Uuid::now_v7()));
        let mut temporary = blocking(move || Temporary::create(path)).await?;
        while let Some(piece) = content.next().await? {
            temporary = blocking(move || temporary.with(&piece)).await?;
        }
        let (path, dir) = (self.path(key), self.dir.clone());
        blocking(move || temporary.become_file(&path, &dir)).await
    }

    async fn get(&self, key: &BlobKey) -> Result<Option<Content>, AppError> {
        let path = self.path(key);
        let opened = blocking(move || open_file(&path)).await?;
        Ok(opened.map(|(file, size)| Content::new(size, InFile(Some(file)))))
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        match tokio::fs::remove_file(self.path(key)).await {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(AppError::internal(err)),
            _ => Ok(()),
        }
    }

    /// Reads the whole directory for each page, since it keeps no order,
    /// and keeps the first keys alone: fine for the stores of one machine,
    /// which a directory is for.
    async fn list(&self, after: Option<&BlobKey>, limit: u32) -> Result<Vec<StoredBlob>, AppError> {
        let (dir, after) = (self.dir.clone(), after.cloned());
        blocking(move || list_dir(&dir, after.as_ref(), limit)).await
    }
}

/// The first `limit` files of `dir` whose names are keys after `after`, with
/// when each was last written, which is when it was stored: a write renames
/// its file into place once it has written it all. A directory that is not
/// there holds none.
fn list_dir(dir: &Path, after: Option<&BlobKey>, limit: u32) -> io::Result<Vec<StoredBlob>> {
    let entries = match std::fs::read_dir(dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    // The first keys so far, the last of them on top: memory for a page,
    // however many files the directory holds.
    let mut first = BinaryHeap::new();
    for entry in entries {
        let entry = entry?;
        // Not a temporary file, whose name starts with `.`, nor anything
        // that is not a file.
        let Some(key) = entry.file_name().to_str().and_then(BlobKey::parse) else {
            continue;
        };
        if after.is_some_and(|after| key <= *after)
            || (first.len() == limit && first.peek().is_none_or(|last| key >= *last))
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        first.push(key);
        if first.len() > limit {
            first.pop();
        }
    }
    let mut page = Vec::with_capacity(first.len());
    for key in first.into_sorted_vec() {
        // One removed since the directory was read is left out.
        let written = match std::fs::metadata(dir.join(key.as_str())) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            metadata => metadata?.modified()?,
        };
        page.push(StoredBlob {
            key,
            stored_at: timestamp(written),
        });
    }
    Ok(page)
}

/// `time` as a [`Timestamp`]. One before 1970, which no file of the store's
/// can have been written at, reads as 1970.
fn timestamp(time: SystemTime) -> Timestamp {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| {
            let seconds = i64::try_from(since.as_secs()).ok()?;
            Timestamp::from_timestamp(seconds, since.subsec_nanos())
        })
        .unwrap_or(Timestamp::UNIX_EPOCH)
}

/// Does `work`, which waits for the disk, where that holds up nothing else.
/// It goes on to its end if the caller stops waiting for it: what it makes
/// is dropped then.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(AppError::internal)?
        .map_err(AppError::internal)
}

/// A file that is being written. Dropping it removes it, so that a write
/// that fails, or whose caller has left, leaves nothing behind.
struct Temporary(Option<Unfinished>);

struct Unfinished {
    file: File,
    path: PathBuf,
}

impl Temporary {
    fn create(path: PathBuf) -> io::Result<Self> {
        let file = create_file(&path)?;
        Ok(Self(Some(Unfinished { file, path })))
    }

    /// The same file, with `piece` at its end.
    fn with(mut self, piece: &[u8]) -> io::Result<Self> {
        let unfinished = self.0.as_mut().expect("it is still being written");
        unfinished.file.write_all(piece)?;
        Ok(self)
    }

    /// Waits until it is on disk, and puts it at `path`, in `dir`.
    fn become_file(mut self, path: &Path, dir: &Path) -> io::Result<()> {
        let finished = self.0.take().expect("it is still being written");
        finished.file.sync_all()?;
        std::fs::rename(&finished.path, path)?;
        sync_dir(dir)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        // To close and remove it may wait for the disk, and requests may run
        // on this thread. A runtime that is ending runs nothing any more, but
        // drops what it is given, which removes the file as well.
        if let (Some(unfinished), Ok(runtime)) = (self.0.take(), Handle::try_current()) {
            runtime.spawn_blocking(move || drop(unfinished));
        }
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        // Best effort: what stopped the write is what matters, and once it
        // is renamed there is none.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What a file holds from here on. `None` once it is at its end, or while a
/// piece is being read.
struct InFile(Option<File>);

#[async_trait]
impl Pieces for InFile {
    async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        let Some(mut file) = self.0.take() else {
            return Ok(None);
        };
        let (file, piece) = blocking(move || {
            let piece = read_piece(&mut file)?;
            Ok((file, piece))
        })
        .await?;
        if piece.is_empty() {
            return Ok(None);
        }
        self.0 = Some(file);
        Ok(Some(piece.into()))
    }
}

/// Opens the file at `path`, if there is one, and says how many bytes it
/// holds.
fn open_file(path: &Path) -> io::Result<Option<(File, u64)>> {
    match File::open(path) {
        Ok(file) => {
            let size = file.metadata()?.len();
            Ok(Some((file, size)))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// The next bytes of `file`, [`PIECE`] at most: none at its end.
fn read_piece(file: &mut File) -> io::Result<Vec<u8>> {
    let mut piece = Vec::with_capacity(PIECE as usize);
    file.take(PIECE).read_to_end(&mut piece)?;
    Ok(piece)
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
fn create_file(path: &Path) -> io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.write(true).create_new(true).open(path)
}

/// Makes a rename in `dir` survive a crash. Only Unix can sync a directory.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    /// Longer than what a test waits for takes.
    const LONG: Duration = Duration::from_secs(10);

    #[tokio::test]
    async fn a_list_leaves_out_temporary_files_and_what_is_not_a_key() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let store = LocalBlobStore::new(dir.path());
        let key = BlobKey::parse("b").expect("a valid key");
        store
            .put(&key, Bytes::from_static(b"b").into())
            .await
            .expect("put");
        for name in [".a.0190.tmp", "A", "a b"] {
            std::fs::write(dir.path().join(name), b"not a key").expect("written");
        }
        // Not `a`, which is the file `A` where names ignore case, as on macOS.
        std::fs::create_dir(dir.path().join("c")).expect("a directory");

        let listed = store.list(None, 10).await.expect("list");

        let keys: Vec<_> = listed.iter().map(|stored| stored.key.as_str()).collect();
        assert_eq!(keys, ["b"]);
    }

    #[tokio::test]
    async fn a_store_whose_directory_is_not_there_lists_nothing() {
        let parent = tempfile::tempdir().expect("a temporary directory");
        let store = LocalBlobStore::new(parent.path().join("files"));

        assert_eq!(store.list(None, 10).await.expect("list"), []);
    }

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
            .put(&key, b"private".to_vec().into())
            .await
            .expect("the content is stored");
        assert_eq!(mode(&dir.path().join("payslip")), "600");
    }

    /// Gives half of a content, and then an error, or nothing for ever.
    struct Half {
        given: bool,
        breaks_off: bool,
    }

    #[async_trait]
    impl Pieces for Half {
        async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
            if self.given {
                if self.breaks_off {
                    return Err(AppError::internal("the line went dead"));
                }
                return std::future::pending().await;
            }
            self.given = true;
            Ok(Some(Bytes::from_static(b"hello")))
        }
    }

    #[tokio::test]
    async fn a_write_that_ends_early_leaves_no_file_behind() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let store = LocalBlobStore::new(dir.path());
        let key = BlobKey::parse("report").expect("a valid key");
        let half = |breaks_off| {
            let given = false;
            Content::new(10, Half { given, breaks_off })
        };
        let files = async |expected| {
            let count = || {
                std::fs::read_dir(dir.path())
                    .expect("the directory")
                    .count()
            };
            while count() != expected {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };

        store.put(&key, half(true)).await.expect_err("it broke off");
        timeout(LONG, files(0)).await.expect("the file is removed");

        let writing = tokio::spawn({
            let store = store.clone();
            async move { store.put(&key, half(false)).await }
        });
        timeout(LONG, files(1)).await.expect("a file is written");
        writing.abort();
        timeout(LONG, files(0)).await.expect("the file is removed");
    }

    #[test]
    fn a_write_that_the_end_of_the_process_cuts_off_leaves_no_file_behind() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let store = LocalBlobStore::new(dir.path());
        let files = || {
            std::fs::read_dir(dir.path())
                .expect("the directory")
                .count()
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        runtime.spawn(async move {
            let key = BlobKey::parse("report").expect("a valid key");
            let (given, breaks_off) = (false, false);
            store
                .put(&key, Content::new(10, Half { given, breaks_off }))
                .await
        });
        runtime.block_on(async {
            let written = async {
                while files() == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            timeout(LONG, written).await.expect("a file is written");
        });
        drop(runtime);

        assert_eq!(files(), 0);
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
