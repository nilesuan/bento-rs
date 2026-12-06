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
/// again while any are left. Each file's content job is queued before its
/// record goes, so that a failure leaves the record for the next try to
/// find, never content that nothing names. A try that stops partway leaves
/// the files it deleted deleted.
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
        self.batch(OwnerId::from_uuid(user.id)).await
    }
}

/// Runs `files:EraseOwnerFiles` jobs, whose payload is the owner's id.
#[async_trait]
impl JobHandler for EraseOwnerFiles {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        self.batch(OwnerId::from_uuid(job.payload()?)).await
    }
}

impl EraseOwnerFiles {
    /// Deletes the owner's next files, and queues a job for the rest.
    async fn batch(&self, owner: OwnerId) -> Result<(), AppError> {
        let files = self.files.some_of_owner(owner, BATCH + 1).await?;
        let more = files.len() > BATCH as usize;
        for file in files.into_iter().take(BATCH as usize) {
            self.jobs.enqueue(removal_of(&file)?).await?;
            match self.files.delete(file.id()).await {
                Ok(()) => {}
                // Gone already: another try of the job got there first.
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        if more {
            self.jobs
                .enqueue(NewJob::new(ERASE_OWNER_FILES, &owner.as_uuid())?)
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use files_domain::{BlobStore, jobs::DELETE_CONTENT};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::testing::FakeJobs;
    use uuid::Uuid;

    use super::*;
    use crate::testing::stored_file;

    fn erased(id: Uuid) -> ErasedUser {
        ErasedUser {
            id,
            email: "ada@example.com".to_owned(),
            until: kernel::Clock::now(&kernel::SystemClock),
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

        let batch = jobs.enqueued();
        let continuation = batch.last().unwrap();
        assert_eq!(continuation.kind(), files_domain::jobs::ERASE_OWNER_FILES);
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
                chrono::Utc::now(),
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
