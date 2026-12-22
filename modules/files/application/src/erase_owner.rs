use std::sync::Arc;

use async_trait::async_trait;
use files_domain::{FileRepository, OwnerId, jobs::ERASE_OWNER_FILES};
use kernel::{AppError, ErasedUser, ErrorKind, Job, JobHandler, Jobs, NewJob, UserEraser};

use crate::delete_content::removal_of;

/// How many of the owner's files are deleted at a time.
const BATCH: u32 = 100;

/// The files module's [`UserEraser`]: deletes the files of an owner who
/// was deleted, as [`DeleteFile`](crate::DeleteFile) deletes one: its
/// record now, its content by a `files:DeleteContent` job.
///
/// It deletes 100 files at a time, so that an owner of many holds up no
/// other module. If there are more, it queues a `files:EraseOwnerFiles`
/// job, which it runs too: that job deletes the next 100, and queues itself
/// again while any are left. The erasure gives the module only a few
/// seconds of each try, so there the job is queued before the first 100
/// go: a batch cut short still leaves the rest to it. Each file's content
/// job is queued before its record goes, so that a failure leaves the
/// record for the next try to find, never content that nothing names. A
/// try that stops partway leaves the files it deleted deleted.
#[derive(Clone)]
pub struct EraseOwnerFiles {
    files: Arc<dyn FileRepository>,
    jobs: Arc<dyn Jobs>,
}

impl EraseOwnerFiles {
    pub fn new(files: Arc<dyn FileRepository>, jobs: Arc<dyn Jobs>) -> Self {
        Self { files, jobs }
    }
}

#[async_trait]
impl UserEraser for EraseOwnerFiles {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.batch(OwnerId::from_uuid(user.id), Rest::First).await
    }
}

/// Runs `files:EraseOwnerFiles` jobs, whose payload is the owner's id.
#[async_trait]
impl JobHandler for EraseOwnerFiles {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        self.batch(OwnerId::from_uuid(job.payload()?), Rest::Last)
            .await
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
    /// Deletes the owner's next files, and queues a job for the rest.
    async fn batch(&self, owner: OwnerId, rest: Rest) -> Result<(), AppError> {
        let files = self.files.some_of_owner(owner, BATCH + 1).await?;
        let more = files.len() > BATCH as usize;
        if more && rest == Rest::First {
            self.queue_the_rest(owner).await?;
        }
        for file in files.into_iter().take(BATCH as usize) {
            self.jobs.enqueue(removal_of(&file)?).await?;
            // No record: the users module records the deletion of the user
            // that this erasure follows (ADR 0049).
            match self.files.delete(file.id(), None).await {
                Ok(()) => {}
                // Gone already: another try of the job got there first.
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        if more && rest == Rest::Last {
            self.queue_the_rest(owner).await?;
        }
        Ok(())
    }

    async fn queue_the_rest(&self, owner: OwnerId) -> Result<(), AppError> {
        self.jobs
            .enqueue(NewJob::new(ERASE_OWNER_FILES, &owner.as_uuid())?)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use files_domain::{BlobStore, ChangeLog, File, FileId, jobs::DELETE_CONTENT};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{Change, ChangeFilter, Page, PageRequest, Timestamp, testing::FakeJobs};
    use uuid::Uuid;

    use super::*;
    use crate::testing::stored_file;

    fn erased(id: Uuid) -> ErasedUser {
        ErasedUser {
            id,
            email: "ada@example.com".to_owned(),
            until: kernel::Clock::now(&kernel::SystemClock),
            deleted_by: kernel::Author::System,
        }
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
            .find(|job| job.kind() == ERASE_OWNER_FILES)
            .expect("a job for the rest");
        assert_eq!(
            files
                .some_of_owner(OwnerId::from_uuid(ada), BATCH)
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
            limit: u32,
        ) -> Result<Vec<File>, AppError> {
            self.inner.some_of_owner(owner_id, limit).await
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
            .filter(|job| job.kind() == ERASE_OWNER_FILES)
            .collect();
        assert_eq!(rest.len(), 1, "the rest is a job's already");
        assert_eq!(rest[0].payload(), format!(r#""{ada}""#));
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
        let job = kernel::Job::new(
            Uuid::now_v7(),
            ERASE_OWNER_FILES,
            format!(r#""{ada}""#),
            1,
            Timestamp::now(),
        );
        let next = || {
            jobs.enqueued()
                .into_iter()
                .filter(|job| job.kind() == ERASE_OWNER_FILES)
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
