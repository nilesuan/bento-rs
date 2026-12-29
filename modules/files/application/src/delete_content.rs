use std::sync::Arc;

use async_trait::async_trait;
use files_domain::{BlobKey, BlobStore, File, jobs::DELETE_CONTENT};
use kernel::{AppError, Job, JobHandler, NewJob};
use serde::{Deserialize, Serialize};

/// What a `files:DeleteContent` job carries: the key of the content to
/// remove.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ContentToDelete {
    pub key: String,
}

/// The `files:DeleteContent` job that removes `file`'s content.
pub(crate) fn removal_of(file: &File) -> Result<NewJob, AppError> {
    NewJob::new(
        DELETE_CONTENT,
        &ContentToDelete {
            key: file.blob_key().to_string(),
        },
    )
}

/// Runs `files:DeleteContent` jobs, which [`DeleteFile`](crate::DeleteFile)
/// queues: removes the content of a deleted file. Content that is gone
/// already is no error, so a job that runs twice does no harm, except
/// [while the module is off](Self::while_off).
#[derive(Clone)]
pub struct DeleteContent {
    blobs: Arc<dyn BlobStore>,
    /// Whether a content that is not there is taken for removed.
    gone_is_done: bool,
}

impl DeleteContent {
    pub fn new(blobs: Arc<dyn BlobStore>) -> Self {
        Self {
            blobs,
            gone_is_done: true,
        }
    }

    /// The same, for a module that is off, and still removes the files of a
    /// user who is deleted (ADR 0170). Nobody may be looking after its
    /// settings any more: a content that is not where they say may well be in
    /// a bucket or a directory that they named before, and once its job is
    /// done, nothing names it. So the job fails while it finds none. It is
    /// tried again, by a worker with other settings perhaps, and then waits
    /// among the dead jobs, with the key. One that ran twice does so too.
    #[must_use]
    pub fn while_off(self) -> Self {
        Self {
            gone_is_done: false,
            ..self
        }
    }
}

#[async_trait]
impl JobHandler for DeleteContent {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let content: ContentToDelete = job.payload()?;
        let key = BlobKey::parse(&content.key).ok_or_else(|| {
            AppError::validation(
                "job.invalid_payload",
                format!("{:?} is not the key of a file's content", content.key),
            )
        })?;
        if !self.gone_is_done && self.blobs.get(&key).await?.is_none() {
            return Err(AppError::internal(format!(
                "nothing is stored under {key} where this server looks: the files module is \
                 off, and the settings of its storage may have changed since it was on. Set them \
                 as they were, then retry this job, or delete it if the content is gone for good"
            )));
        }
        self.blobs.delete(&key).await
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use files_domain::jobs::DELETE_CONTENT;
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{ErrorKind, Timestamp};
    use uuid::Uuid;

    use super::*;
    use crate::testing::stored_file;

    fn job(payload: &str) -> Job {
        Job::new(
            Uuid::now_v7(),
            DELETE_CONTENT,
            payload,
            1,
            Timestamp::UNIX_EPOCH,
        )
    }

    #[tokio::test]
    async fn removes_the_content_and_does_no_harm_when_it_runs_again() {
        let blobs = Arc::new(InMemoryBlobStore::default());
        let file = stored_file(&InMemoryFileRepository::default(), &blobs, Uuid::now_v7()).await;
        let handler = DeleteContent::new(blobs.clone());
        let run = job(&format!(r#"{{"key":"{}"}}"#, file.blob_key()));

        handler.handle(&run).await.unwrap();
        handler.handle(&run).await.unwrap();

        assert!(blobs.get(file.blob_key()).await.unwrap().is_none());
    }

    /// The settings may name another store than the one that it is in.
    #[tokio::test]
    async fn while_the_module_is_off_a_content_that_is_not_there_is_not_taken_for_removed() {
        let (elsewhere, blobs) = (InMemoryBlobStore::default(), InMemoryBlobStore::default());
        let file = stored_file(&InMemoryFileRepository::default(), &blobs, Uuid::now_v7()).await;
        let run = job(&format!(r#"{{"key":"{}"}}"#, file.blob_key()));
        let removes_from = |blobs: &InMemoryBlobStore| {
            let handler = DeleteContent::new(Arc::new(blobs.clone()));
            handler.while_off()
        };

        let err = removes_from(&elsewhere).handle(&run).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal, "it is tried again");
        let why = err.source().expect("a reason").to_string();
        let names_it = format!("nothing is stored under {} ", file.blob_key());
        assert!(why.starts_with(&names_it), "{why}");

        removes_from(&blobs).handle(&run).await.unwrap();
        assert!(blobs.get(file.blob_key()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_payload_without_a_key_can_never_succeed() {
        let handler = DeleteContent::new(Arc::new(InMemoryBlobStore::default()));

        let missing = handler.handle(&job("{}")).await.unwrap_err();
        let not_a_key = handler
            .handle(&job(r#"{"key":"../etc"}"#))
            .await
            .unwrap_err();

        assert_eq!(missing.kind(), ErrorKind::Validation, "never tried again");
        assert_eq!(not_a_key.code(), "job.invalid_payload");
    }
}
