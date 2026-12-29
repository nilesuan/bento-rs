use std::{fmt, sync::Arc};

use files_domain::{
    BlobStore, Content, ContentType, File, FileError, FileInsertNotSaved, FileName, FileRepository,
    LONGEST_SIGNATURE, OwnerId, Pieces,
    authorization::{UPLOAD_FILE, on_file},
    jobs::DELETE_CONTENT,
};
use kernel::{Actor, AppError, Authorizer, Clock, Jobs, NewJob};

use crate::{FileView, delete_content::ContentToDelete};

/// The largest upload that need not say how large it is: such a one is held
/// in memory until it is all here, since policies test its size, and a store
/// wants to know it.
pub const MOST_OF_UNKNOWN_SIZE: usize = 10 * 1024 * 1024;

#[derive(Debug)]
pub struct UploadFileInput {
    /// What the file is called: what a download is saved as.
    pub name: String,
    /// Its media type; `None` for `application/octet-stream`.
    pub content_type: Option<String>,
    /// Read only once the caller may upload it.
    pub content: UploadContent,
}

/// What an uploaded file holds.
pub enum UploadContent {
    /// The caller said how large it is: the store takes it as it arrives.
    OfKnownSize(Content),
    /// The caller did not. It may hold [`MOST_OF_UNKNOWN_SIZE`].
    OfUnknownSize(Box<dyn Pieces>),
}

impl From<Vec<u8>> for UploadContent {
    fn from(content: Vec<u8>) -> Self {
        Self::OfKnownSize(content.into())
    }
}

/// Never the bytes, which may be a private document.
impl fmt::Debug for UploadContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OfKnownSize(content) => content.fmt(f),
            Self::OfUnknownSize(_) => f.write_str("a content of unknown size"),
        }
    }
}

/// Stores a file for the signed-in user, who becomes its owner.
///
/// Needs `files:UploadFile` on `urn:bento::files:file/<id>` of the new file, with its
/// owner (`files:OwnerId`), media type (`files:ContentType`) and size
/// (`files:Size`), so that a policy can, for example, accept only PNG
/// images, or cap the size for a role. Where the media type is one whose
/// files begin in a way of their own, such as `image/png` or
/// `application/pdf` ([`ContentType::signatures`]), the content must begin
/// so too, or the upload is refused, `files.content_type_mismatch`, and
/// nothing is stored (ADR 0162). Any other type is the uploader's word.
///
/// Nothing is read of what the caller may not upload. Where they did not say
/// how large it is, the authorizer is asked about a file of one byte before
/// it is read, and about the file after that: so a policy on the size may
/// refuse one that is in memory already.
///
/// The content is stored before the record. A failure in between leaves
/// content that no record points to, never a record without content. If
/// the record was not saved, the content is removed at once, or, when that
/// fails, by a `files:DeleteContent` job, as a deleted file's is: no record
/// names it, so nothing else would find it. If saving the record had an
/// unknown outcome, the content stays, since the record may exist.
#[derive(Clone)]
pub struct UploadFile {
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
    blobs: Arc<dyn BlobStore>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl UploadFile {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        files: Arc<dyn FileRepository>,
        blobs: Arc<dyn BlobStore>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            files,
            blobs,
            jobs,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        input: UploadFileInput,
    ) -> Result<FileView, AppError> {
        // A file needs an owner, and only a user can be one.
        let owner_id = OwnerId::from_uuid(actor.require_user()?);
        // Policies test the file's facts, normalized, so the record is made
        // first. Nothing is stored unless the caller may upload it.
        let name = FileName::parse(&input.name)?;
        let content_type = match input.content_type.as_deref() {
            Some(value) => ContentType::parse(value)?,
            None => ContentType::octet_stream(),
        };
        let upload = |size| {
            let (name, content_type) = (name.clone(), content_type.clone());
            File::upload(owner_id, name, content_type, size, self.clock.now())
        };
        let mut content = match input.content {
            UploadContent::OfKnownSize(content) => content,
            UploadContent::OfUnknownSize(source) => {
                // Of one byte, not none: a policy may well refuse empty files.
                self.authorizer
                    .authorize(actor, &on_file(UPLOAD_FILE, &upload(1)))
                    .await?;
                Content::of_unknown_size(source, MOST_OF_UNKNOWN_SIZE)
                    .await?
                    .ok_or(FileError::SizeRequired)?
            }
        };
        let file = upload(content.size());
        self.authorizer
            .authorize(actor, &on_file(UPLOAD_FILE, &file))
            .await?;
        // Policies took the type for a fact: where its files begin in a way of
        // their own, this one must begin so too.
        if let Some(signatures) = content_type.signatures() {
            let first = content.first_bytes(LONGEST_SIGNATURE).await?;
            if !signatures.begin(&first) {
                return Err(FileError::ContentTypeMismatch.into());
            }
        }

        self.blobs.put(file.blob_key(), content).await?;
        let file = file.stored(self.clock.now());
        if let Err(err) = self.files.insert(&file).await {
            if FileInsertNotSaved::is_reported_by(&err) {
                if let Err(cleanup) = self.blobs.delete(file.blob_key()).await {
                    tracing::warn!(
                        key = %file.blob_key(),
                        error = ?cleanup,
                        "could not remove the content of a file whose record was not saved"
                    );
                    if let Err(queue) = self.remove_later(&file).await {
                        tracing::warn!(
                            key = %file.blob_key(),
                            error = ?queue,
                            "could not queue the removal of the content of a file whose \
                             record was not saved; it may be left behind"
                        );
                    }
                }
            } else {
                tracing::warn!(
                    key = %file.blob_key(),
                    "kept file content because saving the record had an unknown outcome"
                );
            }
            return Err(err);
        }
        Ok(FileView::from(&file))
    }

    async fn remove_later(&self, file: &File) -> Result<(), AppError> {
        let content = ContentToDelete {
            key: file.blob_key().to_string(),
        };
        self.jobs
            .enqueue(NewJob::new(DELETE_CONTENT, &content)?)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use bytes::Bytes;
    use files_domain::{BlobKey, FileId, StoredBlob, authorization::SIZE};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{
        Change, ErrorKind, Page, PageRequest, TimeDelta, Timestamp,
        testing::{FakeAuthorizer, FakeJobs},
    };
    use uuid::Uuid;

    use super::*;
    use crate::testing::{clock, stored_content, user};

    fn input(content_type: Option<&str>) -> UploadFileInput {
        UploadFileInput {
            name: "notes.txt".to_owned(),
            content_type: content_type.map(str::to_owned),
            content: b"hello".to_vec().into(),
        }
    }

    /// Panics if it is read.
    struct Unread;

    #[async_trait]
    impl Pieces for Unread {
        async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
            panic!("it is read");
        }
    }

    /// One whose content must not be read.
    fn unread(input: UploadFileInput) -> UploadFileInput {
        UploadFileInput {
            content: UploadContent::OfKnownSize(Content::new(5_000_000_000, Unread)),
            ..input
        }
    }

    /// Gives this many bytes, and does not say so.
    struct Unsaid {
        left: usize,
    }

    #[async_trait]
    impl Pieces for Unsaid {
        async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
            let piece = vec![7; self.left.min(1024 * 1024)];
            self.left -= piece.len();
            Ok((!piece.is_empty()).then(|| piece.into()))
        }
    }

    fn of_unknown_size(source: impl Pieces + 'static) -> UploadFileInput {
        UploadFileInput {
            content: UploadContent::OfUnknownSize(Box::new(source)),
            ..input(None)
        }
    }

    fn upload(
        authorizer: Arc<FakeAuthorizer>,
        files: Arc<dyn FileRepository>,
        blobs: &Arc<InMemoryBlobStore>,
    ) -> UploadFile {
        UploadFile::new(
            authorizer,
            files,
            blobs.clone(),
            Arc::new(FakeJobs::new()),
            Arc::new(clock()),
        )
    }

    #[tokio::test]
    async fn stores_the_record_and_the_content_for_the_caller() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let ada = Uuid::now_v7();

        let view = upload(authorizer.clone(), files.clone(), &blobs)
            .execute(&user(ada), input(Some("Text/Plain; charset=utf-8")))
            .await
            .unwrap();

        assert_eq!(view.owner_id, ada);
        assert_eq!(view.name, "notes.txt");
        assert_eq!(view.content_type, "text/plain; charset=utf-8");
        assert_eq!(view.size_bytes, 5);
        let stored = files
            .find_by_id(FileId::from_uuid(view.id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored_content(&blobs, &stored).await, b"hello");
        assert_eq!(authorizer.asked(), [on_file(UPLOAD_FILE, &stored)]);
        assert_eq!(
            authorizer.asked()[0].values(SIZE),
            Some(&["5".to_owned()][..])
        );
    }

    #[tokio::test]
    async fn content_of_no_stated_type_is_an_octet_stream() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(InMemoryFileRepository::default()),
            &blobs,
        );

        let view = uploader
            .execute(&user(Uuid::now_v7()), input(None))
            .await
            .unwrap();

        assert_eq!(view.content_type, "application/octet-stream");
    }

    #[tokio::test]
    async fn nothing_is_read_or_stored_unless_the_caller_may_upload_it() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let authorizer = Arc::new(FakeAuthorizer::deny_all());
        let denied = upload(authorizer.clone(), files.clone(), &blobs);
        let ada = Uuid::now_v7();

        let err = denied
            .execute(&user(ada), unread(input(None)))
            .await
            .unwrap_err();
        let anonymous = denied
            .execute(&Actor::anonymous(), unread(input(None)))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
        let asked = authorizer.asked();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].values(SIZE), Some(&["5000000000".to_owned()][..]));
        let listed = files
            .list_by_owner(OwnerId::from_uuid(ada), PageRequest::default())
            .await
            .unwrap();
        assert!(listed.items().is_empty());
        assert!(blobs.is_empty());
    }

    #[tokio::test]
    async fn an_upload_that_does_not_say_how_large_it_is_is_authorized_before_and_after_it_is_read()
    {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let files = Arc::new(InMemoryFileRepository::default());
        let sizes = |authorizer: &FakeAuthorizer| -> Vec<String> {
            let asked = authorizer.asked();
            let sizes = asked.iter().filter_map(|asked| asked.values(SIZE));
            sizes.flatten().cloned().collect()
        };

        let denying = Arc::new(FakeAuthorizer::deny_all());
        let err = upload(denying.clone(), files.clone(), &blobs)
            .execute(&user(Uuid::now_v7()), of_unknown_size(Unread))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(sizes(&denying), ["1"]);

        let allowing = Arc::new(FakeAuthorizer::allow_all());
        let view = upload(allowing.clone(), files, &blobs)
            .execute(&user(Uuid::now_v7()), of_unknown_size(Unsaid { left: 5 }))
            .await
            .unwrap();
        assert_eq!(view.size_bytes, 5);
        assert_eq!(sizes(&allowing), ["1", "5"]);
    }

    #[tokio::test]
    async fn an_upload_that_does_not_say_how_large_it_is_may_hold_10_mib() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(InMemoryFileRepository::default()),
            &blobs,
        );
        let ada = user(Uuid::now_v7());
        let most = 10 * 1024 * 1024;

        let over = uploader
            .execute(&ada, of_unknown_size(Unsaid { left: most + 1 }))
            .await
            .unwrap_err();
        assert_eq!(over.kind(), ErrorKind::TooLarge);
        assert_eq!(over.code(), "files.size_required");
        assert!(over.to_string().contains("Content-Length"), "{over}");
        assert!(blobs.is_empty());

        let view = uploader
            .execute(&ada, of_unknown_size(Unsaid { left: most }))
            .await
            .unwrap();
        assert_eq!(view.size_bytes, most as u64);
    }

    /// A store that takes a minute to take a content.
    struct Slow(Arc<Mutex<Timestamp>>);

    #[async_trait]
    impl BlobStore for Slow {
        async fn put(&self, _: &BlobKey, _: Content) -> Result<(), AppError> {
            *self.0.lock().unwrap() += TimeDelta::minutes(1);
            Ok(())
        }

        async fn get(&self, _: &BlobKey) -> Result<Option<Content>, AppError> {
            Ok(None)
        }

        async fn delete(&self, _: &BlobKey) -> Result<(), AppError> {
            Ok(())
        }

        async fn list(&self, _: Option<&BlobKey>, _: u32) -> Result<Vec<StoredBlob>, AppError> {
            Ok(Vec::new())
        }
    }

    struct Watch(Arc<Mutex<Timestamp>>);

    impl Clock for Watch {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap()
        }
    }

    #[tokio::test]
    async fn a_file_is_as_new_as_the_end_of_its_upload() {
        let began = clock().0;
        let now = Arc::new(Mutex::new(began));
        let uploader = UploadFile::new(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(InMemoryFileRepository::default()),
            Arc::new(Slow(now.clone())),
            Arc::new(FakeJobs::new()),
            Arc::new(Watch(now)),
        );

        let view = uploader
            .execute(&user(Uuid::now_v7()), input(None))
            .await
            .unwrap();

        assert_eq!(view.created_at, began + TimeDelta::minutes(1));
    }

    /// Gives its bytes one at a time.
    struct ByteByByte(std::vec::IntoIter<u8>);

    #[async_trait]
    impl Pieces for ByteByByte {
        async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
            Ok(self.0.next().map(|byte| Bytes::copy_from_slice(&[byte])))
        }
    }

    /// The first bytes of a real PNG, git's gitweb/static/git-logo.png.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x48";

    fn typed(content_type: Option<&str>, content: UploadContent) -> UploadFileInput {
        UploadFileInput {
            name: "picture".to_owned(),
            content_type: content_type.map(str::to_owned),
            content,
        }
    }

    async fn files_of(files: &InMemoryFileRepository, owner: Uuid) -> usize {
        files
            .list_by_owner(OwnerId::from_uuid(owner), PageRequest::first(10).unwrap())
            .await
            .unwrap()
            .items()
            .len()
    }

    #[tokio::test]
    async fn content_that_does_not_begin_as_its_type_says_is_refused_and_nothing_is_stored() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let uploader = upload(authorizer.clone(), files.clone(), &blobs);
        let ada = Uuid::now_v7();
        let html = b"<!DOCTYPE html><script>alert(1)</script>".to_vec();

        let known = uploader
            .execute(&user(ada), typed(Some("image/png"), html.clone().into()))
            .await
            .unwrap_err();
        let unknown = uploader
            .execute(
                &user(ada),
                typed(
                    Some("image/png"),
                    UploadContent::OfUnknownSize(Box::new(ByteByByte(html.into_iter()))),
                ),
            )
            .await
            .unwrap_err();
        let empty = uploader
            .execute(&user(ada), typed(Some("IMAGE/PNG; x=y"), Vec::new().into()))
            .await
            .unwrap_err();

        for err in [known, unknown, empty] {
            assert_eq!(err.kind(), ErrorKind::Validation);
            assert_eq!(err.code(), "files.content_type_mismatch");
        }
        assert!(blobs.is_empty());
        assert_eq!(files_of(&files, ada).await, 0);
        // Each was refused only once the caller might upload it.
        assert_eq!(authorizer.asked().len(), 4);
    }

    #[tokio::test]
    async fn content_that_begins_as_its_type_says_is_stored_whole_however_it_arrives() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(Arc::new(FakeAuthorizer::allow_all()), files.clone(), &blobs);
        let ada = Uuid::now_v7();

        for content in [
            UploadContent::from(PNG.to_vec()),
            UploadContent::OfKnownSize(Content::new(
                PNG.len() as u64,
                ByteByByte(PNG.to_vec().into_iter()),
            )),
            UploadContent::OfUnknownSize(Box::new(ByteByByte(PNG.to_vec().into_iter()))),
        ] {
            let view = uploader
                .execute(&user(ada), typed(Some("image/png"), content))
                .await
                .unwrap();
            let stored = files
                .find_by_id(FileId::from_uuid(view.id))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored_content(&blobs, &stored).await, PNG);
            assert_eq!(view.size_bytes, PNG.len() as u64);
        }
    }

    #[tokio::test]
    async fn content_of_any_other_type_is_taken_as_it_comes() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(InMemoryFileRepository::default()),
            &blobs,
        );
        let ada = user(Uuid::now_v7());

        for content_type in [None, Some("text/csv"), Some("application/octet-stream")] {
            for content in [b"<html></html>".to_vec(), Vec::new()] {
                uploader
                    .execute(&ada, typed(content_type, content.into()))
                    .await
                    .unwrap();
            }
        }
        assert_eq!(blobs.len(), 6);
    }

    #[tokio::test]
    async fn names_and_content_types_are_checked() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(InMemoryFileRepository::default()),
            &blobs,
        );
        let ada = user(Uuid::now_v7());

        let name = uploader
            .execute(
                &ada,
                UploadFileInput {
                    name: "../secrets".to_owned(),
                    ..unread(input(None))
                },
            )
            .await
            .unwrap_err();
        let content_type = uploader
            .execute(&ada, unread(input(Some("not a type"))))
            .await
            .unwrap_err();

        assert_eq!(name.code(), "files.invalid_name");
        assert_eq!(content_type.code(), "files.invalid_content_type");
        assert!(blobs.is_empty());
    }

    /// Can simulate a failure before saving or a lost reply after saving.
    #[derive(Default)]
    struct BrokenRepository {
        saved: Option<InMemoryFileRepository>,
    }

    #[async_trait]
    impl FileRepository for BrokenRepository {
        async fn insert(&self, file: &File) -> Result<(), AppError> {
            if let Some(saved) = &self.saved {
                saved.insert(file).await.unwrap();
                Err(AppError::internal("lost reply"))
            } else {
                Err(FileInsertNotSaved::app_error("database down"))
            }
        }

        async fn find_by_id(&self, _: FileId) -> Result<Option<File>, AppError> {
            Ok(None)
        }

        async fn list_by_owner(&self, _: OwnerId, _: PageRequest) -> Result<Page<File>, AppError> {
            Ok(Page::empty())
        }

        async fn delete(&self, _: FileId, _: Option<&Change>) -> Result<(), AppError> {
            Ok(())
        }

        async fn some_of_owner(
            &self,
            _: OwnerId,
            _: Timestamp,
            _: u32,
        ) -> Result<Vec<File>, AppError> {
            Ok(Vec::new())
        }

        async fn existing_keys(&self, _: &[BlobKey]) -> Result<Vec<BlobKey>, AppError> {
            Ok(Vec::new())
        }

        async fn newest_besides(
            &self,
            _: Option<OwnerId>,
            _: u32,
        ) -> Result<Vec<BlobKey>, AppError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn content_whose_record_is_not_saved_is_removed() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(BrokenRepository::default()),
            &blobs,
        );

        let err = uploader
            .execute(&user(Uuid::now_v7()), input(None))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "internal");
        assert!(blobs.is_empty());
    }

    /// A store that takes content, and then cannot remove it.
    #[derive(Default)]
    struct CannotRemove {
        keys: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl BlobStore for CannotRemove {
        async fn put(&self, key: &BlobKey, _: Content) -> Result<(), AppError> {
            self.keys.lock().unwrap().push(key.to_string());
            Ok(())
        }

        async fn get(&self, _: &BlobKey) -> Result<Option<Content>, AppError> {
            Ok(None)
        }

        async fn delete(&self, _: &BlobKey) -> Result<(), AppError> {
            Err(AppError::internal("the store stopped answering"))
        }

        async fn list(&self, _: Option<&BlobKey>, _: u32) -> Result<Vec<StoredBlob>, AppError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn content_whose_record_is_not_saved_and_that_cannot_be_removed_is_left_to_a_job() {
        let blobs = Arc::new(CannotRemove::default());
        let jobs = Arc::new(FakeJobs::new());
        let uploader = UploadFile::new(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(BrokenRepository::default()),
            blobs.clone(),
            jobs.clone(),
            Arc::new(clock()),
        );

        let err = uploader
            .execute(&user(Uuid::now_v7()), input(None))
            .await
            .unwrap_err();

        assert!(
            FileInsertNotSaved::is_reported_by(&err),
            "the upload fails as the record did"
        );
        let key = blobs.keys.lock().unwrap()[0].clone();
        let queued = jobs.enqueued();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind(), DELETE_CONTENT);
        assert_eq!(queued[0].payload(), format!(r#"{{"key":"{key}"}}"#));
    }

    #[tokio::test]
    async fn content_is_kept_when_the_insert_reply_is_lost() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let saved = InMemoryFileRepository::default();
        let uploader = upload(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(BrokenRepository {
                saved: Some(saved.clone()),
            }),
            &blobs,
        );
        let owner = Uuid::now_v7();

        let err = uploader
            .execute(&user(owner), input(None))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "internal");
        let records = saved
            .list_by_owner(OwnerId::from_uuid(owner), PageRequest::default())
            .await
            .unwrap()
            .into_items();
        assert_eq!(records.len(), 1);
        assert_eq!(stored_content(&blobs, &records[0]).await, b"hello");
    }
}
