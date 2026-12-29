use std::sync::Arc;

use async_trait::async_trait;
use files_domain::{BlobKey, BlobStore, File, jobs::DELETE_CONTENT};
use kernel::{AppError, Job, JobHandler, NewJob};
use serde::{Deserialize, Serialize};

use crate::whereabouts::{Store, Whereabouts, not_there};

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
/// already is no error, so a job that runs twice does no harm.
#[derive(Clone)]
pub struct DeleteContent {
    blobs: Arc<dyn BlobStore>,
    /// What it asks of the store first, while the module is off.
    whereabouts: Option<Whereabouts>,
}

impl DeleteContent {
    pub fn new(blobs: Arc<dyn BlobStore>) -> Self {
        Self {
            blobs,
            whereabouts: None,
        }
    }

    /// The same, while the module is off, when its store may be another one
    /// than the content is in (ADR 0170): the job fails there, since it is
    /// all that names the content. Where no file is left to tell by, it takes
    /// the content for gone, as one that runs twice has to, and logs its key.
    pub(crate) fn while_off(self, whereabouts: Whereabouts) -> Self {
        Self {
            whereabouts: Some(whereabouts),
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
        if let Some(whereabouts) = &self.whereabouts {
            match whereabouts.look(&key, None).await? {
                Store::Right => {}
                Store::Another => return Err(not_there(&key)),
                Store::Unknown => tracing::warn!(
                    %key,
                    "a deleted file's content is not where this server looks, and no other file \
                     is left to tell whether it looks in the right place, while the files module \
                     is off: taking it for removed already"
                ),
            }
        }
        self.blobs.delete(&key).await
    }
}

#[cfg(test)]
mod tests {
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

    /// What runs the jobs while the module is off, with `files` as its
    /// records and `blobs` as its store.
    fn while_off(files: &InMemoryFileRepository, blobs: &InMemoryBlobStore) -> DeleteContent {
        let blobs = Arc::new(blobs.clone());
        let whereabouts = Whereabouts::new(Arc::new(files.clone()), blobs.clone());
        DeleteContent::new(blobs).while_off(whereabouts)
    }

    /// The settings may name another store than the one that it is in.
    #[tokio::test]
    async fn while_the_module_is_off_a_content_is_gone_only_from_the_right_store() {
        let files = InMemoryFileRepository::default();
        let (elsewhere, blobs) = (InMemoryBlobStore::default(), InMemoryBlobStore::default());
        stored_file(&files, &blobs, Uuid::now_v7()).await;
        // One whose record is gone already.
        let deleted = stored_file(&InMemoryFileRepository::default(), &blobs, Uuid::now_v7()).await;
        let run = job(&format!(r#"{{"key":"{}"}}"#, deleted.blob_key()));

        let err = while_off(&files, &elsewhere)
            .handle(&run)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal, "it is tried again");
        let why = std::error::Error::source(&err)
            .expect("a reason")
            .to_string();
        assert!(why.contains(deleted.blob_key().as_str()), "{why}");

        for _ in ["removed", "gone already"] {
            while_off(&files, &blobs).handle(&run).await.unwrap();
            assert!(blobs.get(deleted.blob_key()).await.unwrap().is_none());
        }
    }

    /// Nothing is left then to tell the right store by.
    #[tokio::test]
    async fn while_the_module_is_off_the_job_of_the_last_file_of_all_can_run_again() {
        let no_files = InMemoryFileRepository::default();
        let blobs = InMemoryBlobStore::default();
        let last = stored_file(&InMemoryFileRepository::default(), &blobs, Uuid::now_v7()).await;
        let run = job(&format!(r#"{{"key":"{}"}}"#, last.blob_key()));

        for _ in ["removed", "gone already"] {
            while_off(&no_files, &blobs).handle(&run).await.unwrap();
            assert!(blobs.get(last.blob_key()).await.unwrap().is_none());
        }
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
