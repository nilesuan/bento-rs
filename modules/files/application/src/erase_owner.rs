use std::sync::Arc;

use async_trait::async_trait;
use files_domain::{
    FileRepository, OwnerId,
    jobs::{ERASE_OWNER_FILES, ERASE_OWNER_FILES_UNTIL},
};
use kernel::{
    AppError, ErasedUser, ErrorKind, Job, JobHandler, Jobs, NewJob, Timestamp, UserEraser,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    delete_content::removal_of,
    whereabouts::{Store, Whereabouts, not_there},
};

/// How many of the owner's files are deleted at a time.
const BATCH: u32 = 100;

/// The files module's [`UserEraser`]: deletes the files of an owner who
/// was deleted, as [`DeleteFile`](crate::DeleteFile) deletes one: its
/// record now, its content by a `files:DeleteContent` job.
///
/// It deletes those created until the time that the pass of the erasure
/// erases until ([`ErasedUser::until`]), and no other: an account that the
/// same identity made again since, under the same id, keeps its own, even
/// from a copy of a job of this erasure that runs late (ADR 0094).
///
/// It deletes 100 files at a time, so that an owner of many holds up no
/// other module. If there are more, it queues a `files:EraseOwnerFilesUntil`
/// job, with the same time, which it runs too: that job deletes the next
/// 100, and queues itself again, with the same time, while any are left.
/// The erasure gives the module only a few seconds of each try, so there
/// the job is queued before the first 100 go: a batch cut short still
/// leaves the rest to it. Each file's content job is queued before its
/// record goes, so that a failure leaves the record for the next try to
/// find, never content that nothing names. A try that stops partway leaves
/// the files it deleted deleted.
///
/// While the module is off, the erasure makes sure of the store, and leaves
/// every file to that job ([`Self::while_off`]).
#[derive(Clone)]
pub struct EraseOwnerFiles {
    files: Arc<dyn FileRepository>,
    jobs: Arc<dyn Jobs>,
    /// What it asks of the store, while the module is off.
    whereabouts: Option<Whereabouts>,
}

impl EraseOwnerFiles {
    pub fn new(files: Arc<dyn FileRepository>, jobs: Arc<dyn Jobs>) -> Self {
        Self {
            files,
            jobs,
            whereabouts: None,
        }
    }

    /// The same, while the module is off, when its store may be another one
    /// than the files are in (ADR 0170). Unless it holds files that it knows,
    /// the erasure fails and leaves the records, which name the contents for
    /// as long as it takes. If it does, the erasure queues a job that deletes
    /// them all and says that the store was found: once a try has removed the
    /// last content that was there and then stopped, nothing shows it any
    /// more.
    pub(crate) fn while_off(self, whereabouts: Whereabouts) -> Self {
        Self {
            whereabouts: Some(whereabouts),
            ..self
        }
    }
}

#[async_trait]
impl UserEraser for EraseOwnerFiles {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        let owner = OwnerId::from_uuid(user.id);
        match &self.whereabouts {
            Some(whereabouts) => self.find_the_store(whereabouts, owner, user.until).await,
            None => self.batch(owner, user.until, Rest::First).await,
        }
    }
}

/// What a `files:EraseOwnerFilesUntil` job carries: whose files it deletes,
/// and until when they were created.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnerFiles {
    owner_id: Uuid,
    until: Timestamp,
    /// Whether what queued it, while the module was off, found the store
    /// that the files are in. One queued while the module is on, or by a
    /// release before 0.5.0, does not say.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    store_found: bool,
}

/// Runs `files:EraseOwnerFilesUntil` jobs, and the `files:EraseOwnerFiles`
/// jobs, whose payload is the owner's id alone, that a release before 0.3.0
/// queued, or a worker of 0.3.0 that ran one of those, for the rest. They
/// delete the files created until the job was queued: it keeps that time
/// through every try, and when an admin retries it, so that one that runs
/// late deletes none of the files of an account that the same identity made
/// again since, under the same id (ADR 0142). The rest goes to a
/// `files:EraseOwnerFilesUntil` job, which carries the time.
#[async_trait]
impl JobHandler for EraseOwnerFiles {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let files = if job.kind() == ERASE_OWNER_FILES {
            OwnerFiles {
                owner_id: job.payload()?,
                until: job.enqueued_at(),
                store_found: false,
            }
        } else {
            job.payload()?
        };
        let owner = OwnerId::from_uuid(files.owner_id);
        match &self.whereabouts {
            Some(whereabouts) if !files.store_found => {
                self.find_the_store(whereabouts, owner, files.until).await
            }
            _ => self.batch(owner, files.until, Rest::Last).await,
        }
    }
}

/// When a batch queues the job that deletes the rest of the owner's files.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rest {
    /// Before the batch: in the erasure, whose few seconds may run out
    /// before the batch is done. The job may then start on the same files:
    /// deleting one twice does no harm.
    First,
    /// Once the batch is done: in a job of its own, which has a minute, so
    /// that the next job does not delete the same files at the same time.
    Last,
}

impl EraseOwnerFiles {
    /// While the module is off: queues the job that deletes the owner's
    /// files, if there are any, once it has found them in the store.
    async fn find_the_store(
        &self,
        whereabouts: &Whereabouts,
        owner: OwnerId,
        until: Timestamp,
    ) -> Result<(), AppError> {
        let Some(file) = self.files.some_of_owner(owner, until, 1).await?.pop() else {
            return Ok(());
        };
        match whereabouts.look(&file.blob_key).await? {
            Store::Right => self.queue_the_rest(owner, until).await,
            Store::Another | Store::Unknown => Err(not_there(&file.blob_key)),
        }
    }

    /// Deletes the next of the owner's files that were created at or before
    /// `until`, and queues a job for the rest.
    async fn batch(&self, owner: OwnerId, until: Timestamp, rest: Rest) -> Result<(), AppError> {
        let files = self.files.some_of_owner(owner, until, BATCH + 1).await?;
        // The store was found, and the settings may have changed since.
        if let (Some(whereabouts), Some(file)) = (&self.whereabouts, files.first())
            && whereabouts.look(&file.blob_key).await? == Store::Another
        {
            return Err(not_there(&file.blob_key));
        }
        let more = files.len() > BATCH as usize;
        if more && rest == Rest::First {
            self.queue_the_rest(owner, until).await?;
        }
        for file in files.into_iter().take(BATCH as usize) {
            self.jobs.enqueue(removal_of(&file.blob_key)?).await?;
            // No record: the users module records the deletion of the user
            // that this erasure follows (ADR 0049).
            match self.files.delete(file.id, None).await {
                Ok(()) => {}
                // Gone already: another try of the job got there first.
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        if more && rest == Rest::Last {
            self.queue_the_rest(owner, until).await?;
        }
        Ok(())
    }

    /// Queues the job that deletes the rest, with the same time. While the
    /// module is off, only what has found the store comes here.
    async fn queue_the_rest(&self, owner: OwnerId, until: Timestamp) -> Result<(), AppError> {
        let rest = OwnerFiles {
            owner_id: owner.as_uuid(),
            until,
            store_found: self.whereabouts.is_some(),
        };
        self.jobs
            .enqueue(NewJob::new(ERASE_OWNER_FILES_UNTIL, &rest)?)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use files_domain::{
        BlobKey, BlobStore, ChangeLog, File, FileId, FileToErase, jobs::DELETE_CONTENT,
    };
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{Change, ChangeFilter, Page, PageRequest, Timestamp, testing::FakeJobs};
    use uuid::Uuid;

    use super::*;
    use crate::testing::stored_file;

    /// Until when the erasure's pass erases, in these tests: a day after
    /// the files that `stored_file` makes were created.
    const UNTIL: &str = "2026-01-02T00:00:00Z";

    fn erased(id: Uuid) -> ErasedUser {
        ErasedUser {
            id,
            email: "ada@example.com".to_owned(),
            until: UNTIL.parse().unwrap(),
            deleted_by: kernel::Author::System,
        }
    }

    /// What a `files:EraseOwnerFilesUntil` job for `owner` carries.
    fn rest_of(owner: Uuid, until: &str) -> String {
        format!(r#"{{"ownerId":"{owner}","until":"{until}"}}"#)
    }

    fn job(kind: kernel::JobKind, payload: &str) -> kernel::Job {
        kernel::Job::new(Uuid::now_v7(), kind, payload, 1, Timestamp::now())
    }

    /// A file of `owner`'s, created `at`.
    async fn file_created(files: &InMemoryFileRepository, owner: Uuid, at: &str) -> File {
        let file = File::upload(
            OwnerId::from_uuid(owner),
            files_domain::FileName::parse("new.txt").unwrap(),
            files_domain::ContentType::parse("text/plain").unwrap(),
            3,
            at.parse().unwrap(),
        );
        files.insert(&file).await.unwrap();
        file
    }

    #[tokio::test]
    async fn deletes_every_record_of_the_owner_and_queues_the_removal_of_each_content() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let jobs = Arc::new(FakeJobs::new());
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        let mut hers = Vec::new();
        for _ in 0..(BATCH + 5) {
            hers.push(stored_file(&files, &blobs, ada).await);
        }
        let his = stored_file(&files, &blobs, bob).await;
        let eraser = EraseOwnerFiles::new(files.clone(), jobs.clone());

        eraser.erase_user(&erased(ada)).await.unwrap();

        let continuation = jobs
            .enqueued()
            .into_iter()
            .find(|job| job.kind() == ERASE_OWNER_FILES_UNTIL)
            .expect("a job for the rest");
        assert_eq!(continuation.payload(), rest_of(ada, UNTIL));
        assert_eq!(
            files
                .some_of_owner(OwnerId::from_uuid(ada), Timestamp::MAX, BATCH)
                .await
                .unwrap()
                .len(),
            5
        );
        kernel::JobHandler::handle(
            &eraser,
            &kernel::Job::new(
                Uuid::now_v7(),
                continuation.kind(),
                continuation.payload(),
                1,
                Timestamp::now(),
            ),
        )
        .await
        .unwrap();
        for file in &hers {
            assert_eq!(files.find_by_id(file.id()).await.unwrap(), None);
        }
        assert_eq!(files.find_by_id(his.id()).await.unwrap(), Some(his.clone()));
        let queued: Vec<_> = jobs
            .enqueued()
            .into_iter()
            .filter(|j| j.kind() == DELETE_CONTENT)
            .collect();
        assert_eq!(queued.len(), hers.len(), "one job for each content");
        assert!(queued.iter().all(|job| job.kind() == DELETE_CONTENT));
        assert!(
            blobs.get(his.blob_key()).await.unwrap().is_some(),
            "his content stays"
        );

        eraser.erase_user(&erased(ada)).await.unwrap();
        assert_eq!(jobs.enqueued().len(), hers.len() + 1, "nothing more to do");
        let records = ChangeLog::list(
            &*files,
            &ChangeFilter::default(),
            PageRequest::first(10).unwrap(),
        )
        .await
        .unwrap();
        assert!(
            records.items().is_empty(),
            "the users module records the deletion that the erasure follows (ADR 0049)"
        );
    }

    /// The files, whose store fails once `deletes` of them have gone: a
    /// batch cut short.
    struct FailsPartway {
        inner: Arc<InMemoryFileRepository>,
        deletes: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl FileRepository for FailsPartway {
        async fn insert(&self, file: &File) -> Result<(), AppError> {
            self.inner.insert(file).await
        }

        async fn find_by_id(&self, id: FileId) -> Result<Option<File>, AppError> {
            self.inner.find_by_id(id).await
        }

        async fn list_by_owner(
            &self,
            owner_id: OwnerId,
            page: PageRequest,
        ) -> Result<Page<File>, AppError> {
            self.inner.list_by_owner(owner_id, page).await
        }

        async fn delete(&self, id: FileId, change: Option<&Change>) -> Result<(), AppError> {
            let left = self.deletes.load(std::sync::atomic::Ordering::SeqCst);
            if left == 0 {
                return Err(AppError::internal("the store stopped answering"));
            }
            self.deletes
                .store(left - 1, std::sync::atomic::Ordering::SeqCst);
            self.inner.delete(id, change).await
        }

        async fn some_of_owner(
            &self,
            owner_id: OwnerId,
            until: Timestamp,
            limit: u32,
        ) -> Result<Vec<FileToErase>, AppError> {
            self.inner.some_of_owner(owner_id, until, limit).await
        }

        async fn existing_keys(&self, keys: &[BlobKey]) -> Result<Vec<BlobKey>, AppError> {
            self.inner.existing_keys(keys).await
        }

        async fn newest_keys(&self, limit: u32) -> Result<Vec<BlobKey>, AppError> {
            self.inner.newest_keys(limit).await
        }
    }

    #[tokio::test]
    async fn in_the_erasure_the_rest_is_left_to_a_job_before_the_batch_can_be_cut_short() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let jobs = Arc::new(FakeJobs::new());
        let ada = Uuid::now_v7();
        for _ in 0..(BATCH + 5) {
            stored_file(&files, &blobs, ada).await;
        }
        let eraser = EraseOwnerFiles::new(
            Arc::new(FailsPartway {
                inner: files.clone(),
                deletes: std::sync::atomic::AtomicUsize::new(3),
            }),
            jobs.clone(),
        );

        let err = eraser.erase_user(&erased(ada)).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "the try fails");
        let rest: Vec<_> = jobs
            .enqueued()
            .into_iter()
            .filter(|job| job.kind() == ERASE_OWNER_FILES_UNTIL)
            .collect();
        assert_eq!(rest.len(), 1, "the rest is a job's already");
        assert_eq!(rest[0].payload(), rest_of(ada, UNTIL));
    }

    #[tokio::test]
    async fn a_job_of_its_own_queues_the_next_only_once_its_batch_is_done() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let jobs = Arc::new(FakeJobs::new());
        let ada = Uuid::now_v7();
        for _ in 0..(BATCH + 5) {
            stored_file(&files, &blobs, ada).await;
        }
        let cut_short = EraseOwnerFiles::new(
            Arc::new(FailsPartway {
                inner: files.clone(),
                deletes: std::sync::atomic::AtomicUsize::new(3),
            }),
            jobs.clone(),
        );
        let job = job(ERASE_OWNER_FILES_UNTIL, &rest_of(ada, UNTIL));
        let next = || {
            jobs.enqueued()
                .into_iter()
                .filter(|job| job.kind() == ERASE_OWNER_FILES_UNTIL)
                .count()
        };

        let err = kernel::JobHandler::handle(&cut_short, &job)
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(next(), 0, "no second job deletes the same files meanwhile");

        let whole = EraseOwnerFiles::new(files.clone(), jobs.clone());
        kernel::JobHandler::handle(&whole, &job).await.unwrap();

        assert_eq!(next(), 1, "the next job, once this one's 100 are gone");
    }

    /// The eraser of a module that is off, with `files` as its records and
    /// `blobs` as its store.
    fn while_off(
        files: Arc<dyn FileRepository>,
        blobs: &InMemoryBlobStore,
        jobs: &Arc<FakeJobs>,
    ) -> EraseOwnerFiles {
        let whereabouts = Whereabouts::new(files.clone(), Arc::new(blobs.clone()));
        EraseOwnerFiles::new(files, jobs.clone()).while_off(whereabouts)
    }

    /// How many files `owner` has left.
    async fn left(files: &InMemoryFileRepository, owner: Uuid) -> usize {
        let owner = OwnerId::from_uuid(owner);
        let left = files.some_of_owner(owner, Timestamp::MAX, 10 * BATCH).await;
        left.unwrap().len()
    }

    /// The payload of the job that says that the store was found.
    fn rest_in_the_right_store(owner: Uuid) -> String {
        format!(r#"{{"ownerId":"{owner}","until":"{UNTIL}","storeFound":true}}"#)
    }

    /// Its settings may name another store than the one that they are in. The
    /// records then stay, and name the contents.
    #[tokio::test]
    async fn while_the_module_is_off_it_deletes_nothing_until_it_has_found_the_store() {
        let files = Arc::new(InMemoryFileRepository::default());
        let (elsewhere, blobs) = (InMemoryBlobStore::default(), InMemoryBlobStore::default());
        let jobs = Arc::new(FakeJobs::new());
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        // Hers are the only files so far, and show that it is another store.
        for _ in 0..(BATCH + 5) {
            stored_file(&files, &blobs, ada).await;
        }
        // Queued for the rest before the module was turned off.
        let earlier = job(ERASE_OWNER_FILES_UNTIL, &rest_of(ada, UNTIL));
        // Queued by what found the store, whose settings are lost since.
        let found = job(ERASE_OWNER_FILES_UNTIL, &rest_in_the_right_store(ada));

        let lost = while_off(files.clone(), &elsewhere, &jobs);
        for tried in [
            lost.erase_user(&erased(ada)).await,
            lost.handle(&earlier).await,
            lost.handle(&found).await,
        ] {
            assert_eq!(tried.unwrap_err().kind(), ErrorKind::Internal);
        }
        assert_eq!(left(&files, ada).await, BATCH as usize + 5);
        assert!(jobs.enqueued().is_empty(), "nor is a content removed");

        let bobs = stored_file(&files, &blobs, bob).await;
        let right = while_off(files.clone(), &blobs, &jobs);
        right.erase_user(&erased(ada)).await.unwrap();
        right.handle(&earlier).await.unwrap();
        assert_eq!(left(&files, ada).await, BATCH as usize + 5, "by a job");
        let queued = jobs.enqueued();
        assert_eq!(queued.len(), 2);
        for job in &queued {
            assert_eq!(job.kind(), ERASE_OWNER_FILES_UNTIL);
            assert_eq!(job.payload(), rest_in_the_right_store(ada));
        }

        right.handle(&found).await.unwrap();
        assert_eq!(left(&files, ada).await, 5);
        let next = jobs.enqueued().pop().expect("a job for the rest");
        assert_eq!(next.payload(), rest_in_the_right_store(ada));
        right
            .handle(&job(next.kind(), next.payload()))
            .await
            .unwrap();
        assert_eq!(left(&files, ada).await, 0);
        assert_eq!(files.find_by_id(bobs.id()).await.unwrap(), Some(bobs));
        // An owner who has none asks nothing of the store.
        lost.erase_user(&erased(ada)).await.unwrap();
    }

    /// The content of the last file of all may be gone before its record is,
    /// where a try stops between the two. Nothing then shows the store.
    #[tokio::test]
    async fn while_the_module_is_off_a_job_that_was_cut_short_ends_with_the_last_file_of_all() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let jobs = Arc::new(FakeJobs::new());
        let ada = Uuid::now_v7();
        let last = stored_file(&files, &blobs, ada).await;
        let cut_short = Arc::new(FailsPartway {
            inner: files.clone(),
            deletes: std::sync::atomic::AtomicUsize::new(0),
        });

        let whole = while_off(files.clone(), &blobs, &jobs);
        whole.erase_user(&erased(ada)).await.unwrap();
        let [found] = jobs.enqueued().try_into().expect("one job");
        let found = job(found.kind(), found.payload());
        let err = while_off(cut_short, &blobs, &jobs)
            .handle(&found)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(jobs.enqueued()[1].kind(), DELETE_CONTENT);
        blobs.delete(last.blob_key()).await.unwrap();

        let meanwhile = whole.erase_user(&erased(ada)).await;
        assert!(meanwhile.is_err(), "it finds no store to be sure of");
        whole.handle(&found).await.unwrap();

        assert_eq!(left(&files, ada).await, 0);
        whole.erase_user(&erased(ada)).await.unwrap();
    }

    /// A copy of a job for the rest of a deleted owner's files that runs
    /// late, once the same identity has made its account again under the
    /// same id, deletes only the files created until the pass of the
    /// erasure that queued it: none of the new account's. Each job passes
    /// that time on to the next (ADR 0094).
    #[tokio::test]
    async fn deletes_only_the_files_created_until_the_pass_and_passes_that_time_on() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let jobs = Arc::new(FakeJobs::new());
        let ada = Uuid::now_v7();
        let mut hers = Vec::new();
        for _ in 0..(2 * BATCH + 5) {
            hers.push(stored_file(&files, &blobs, ada).await);
        }
        let at_the_time = file_created(&files, ada, UNTIL).await;
        // Created a microsecond later: by an account made again.
        let new = file_created(&files, ada, "2026-01-02T00:00:00.000001Z").await;
        let eraser = EraseOwnerFiles::new(files.clone(), jobs.clone());
        let rest = || {
            jobs.enqueued()
                .into_iter()
                .filter(|job| job.kind() == ERASE_OWNER_FILES_UNTIL)
                .map(|job| job.payload().to_owned())
                .collect::<Vec<_>>()
        };

        eraser.erase_user(&erased(ada)).await.unwrap();
        let [first] = rest().try_into().expect("one job for the rest");
        kernel::JobHandler::handle(&eraser, &job(ERASE_OWNER_FILES_UNTIL, &first))
            .await
            .unwrap();
        let [_, next] = rest().try_into().expect("which queues the next");
        assert_eq!(next, rest_of(ada, UNTIL), "with the same time");
        kernel::JobHandler::handle(&eraser, &job(ERASE_OWNER_FILES_UNTIL, &next))
            .await
            .unwrap();

        for file in hers.iter().chain([&at_the_time]) {
            assert_eq!(files.find_by_id(file.id()).await.unwrap(), None);
        }
        assert_eq!(
            files.find_by_id(new.id()).await.unwrap(),
            Some(new),
            "the new account's stays"
        );
        assert_eq!(rest().len(), 2, "and nothing is left to queue");
    }

    /// A job that a release before 0.3.0 queued carries the owner's id
    /// alone. It deletes the files created until it was queued, and none
    /// that an account made again under the id has since, however late it
    /// runs; and the job for the rest carries that time (ADR 0142).
    #[tokio::test]
    async fn a_job_that_carries_no_time_deletes_only_the_files_created_until_it_was_queued() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let jobs = Arc::new(FakeJobs::new());
        let ada = Uuid::now_v7();
        let mut hers = Vec::new();
        for _ in 0..(BATCH + 5) {
            hers.push(stored_file(&files, &blobs, ada).await);
        }
        hers.push(file_created(&files, ada, UNTIL).await);
        // Created a microsecond after the job was queued: by an account
        // made again.
        let new = file_created(&files, ada, "2026-01-02T00:00:00.000001Z").await;
        let eraser = EraseOwnerFiles::new(files.clone(), jobs.clone());
        let earlier = kernel::Job::new(
            Uuid::now_v7(),
            ERASE_OWNER_FILES,
            format!(r#""{ada}""#),
            2,
            UNTIL.parse().unwrap(),
        );

        kernel::JobHandler::handle(&eraser, &earlier).await.unwrap();

        let rest: Vec<_> = jobs
            .enqueued()
            .into_iter()
            .filter(|job| job.kind() != DELETE_CONTENT)
            .collect();
        assert_eq!(rest.len(), 1, "a job for the rest");
        assert_eq!(rest[0].kind(), ERASE_OWNER_FILES_UNTIL);
        assert_eq!(rest[0].payload(), rest_of(ada, UNTIL));
        kernel::JobHandler::handle(&eraser, &job(ERASE_OWNER_FILES_UNTIL, rest[0].payload()))
            .await
            .unwrap();
        // Handed out again, as by a queue that delivers twice.
        kernel::JobHandler::handle(&eraser, &earlier).await.unwrap();
        for file in &hers {
            assert_eq!(files.find_by_id(file.id()).await.unwrap(), None);
        }
        assert_eq!(
            files.find_by_id(new.id()).await.unwrap(),
            Some(new),
            "the new account's stays"
        );
    }

    #[tokio::test]
    async fn a_payload_that_names_no_owner_can_never_succeed() {
        let eraser = EraseOwnerFiles::new(
            Arc::new(InMemoryFileRepository::default()),
            Arc::new(FakeJobs::new()),
        );

        for (kind, payload) in [
            (
                ERASE_OWNER_FILES_UNTIL,
                r#"{"ownerId":"nobody","until":"2026-01-02T00:00:00Z"}"#,
            ),
            (
                ERASE_OWNER_FILES_UNTIL,
                r#""00000000-0000-0000-0000-000000000000""#,
            ),
            (
                ERASE_OWNER_FILES,
                r#"{"ownerId":"00000000-0000-0000-0000-000000000000"}"#,
            ),
        ] {
            let err = kernel::JobHandler::handle(&eraser, &job(kind, payload))
                .await
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Validation, "{payload}");
        }
    }

    #[tokio::test]
    async fn keeps_the_records_while_their_contents_cannot_be_queued_for_removal() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let ada = Uuid::now_v7();
        let file = stored_file(&files, &blobs, ada).await;
        let eraser = EraseOwnerFiles::new(files.clone(), Arc::new(FakeJobs::down()));

        let err = eraser.erase_user(&erased(ada)).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(
            files.find_by_id(file.id()).await.unwrap(),
            Some(file),
            "the next try finds it"
        );
    }
}
