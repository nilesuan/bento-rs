use std::{error::Error as _, sync::Arc};

use jobs_domain::{
    ClaimedJob, DeadJob, DeadJobRepository, JobQueue, UniqueKeys, clip_error, retry_delay,
};
use kernel::{AppError, Clock, ErrorKind, Timestamp};

use crate::{
    Claim,
    enqueue_job::{refresh, release},
};

/// Ends a try with what its handler returned.
#[derive(Clone)]
pub struct FinishJob {
    queue: Arc<dyn JobQueue>,
    dead: Arc<dyn DeadJobRepository>,
    keys: Arc<dyn UniqueKeys>,
    clock: Arc<dyn Clock>,
}

/// What became of a job after a try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The try succeeded: the job is done.
    Done,
    /// The try failed, and the job will be tried again from `at`.
    Retried { at: Timestamp },
    /// The job is kept as a dead job: the try failed for good, or it was
    /// the last one the job's kind allows.
    Dead,
}

impl Outcome {
    /// `done`, `retried` or `dead`: for logs and metrics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Retried { .. } => "retried",
            Self::Dead => "dead",
        }
    }
}

impl FinishJob {
    pub fn new(
        queue: Arc<dyn JobQueue>,
        dead: Arc<dyn DeadJobRepository>,
        keys: Arc<dyn UniqueKeys>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            queue,
            dead,
            keys,
            clock,
        }
    }

    /// Ends `claim`'s try with what its handler returned:
    /// - success completes the job;
    /// - an `Internal` error gives it back, to be tried again after
    ///   [`retry_delay`], while its kind allows more tries;
    /// - any other error, or one on the last try, keeps it as a dead job.
    ///
    /// A job unique by a key releases it once it is done or dead, and keeps
    /// it while it waits to be tried again. If the claim's lease has run out
    /// and another worker has claimed the job since, this changes nothing,
    /// the key included.
    pub async fn execute(
        &self,
        claim: &Claim,
        outcome: Result<(), AppError>,
    ) -> Result<Outcome, AppError> {
        let err = match outcome {
            Ok(()) => {
                // Another claim may hold it, its lease having run out: then
                // that claim's try ends it, and releases its key.
                if self.queue.complete(&claim.job).await?
                    && let Some(key) = claim.job.job().unique_key()
                {
                    release(&*self.keys, claim.job.job(), key).await;
                }
                return Ok(Outcome::Done);
            }
            Err(err) => err,
        };
        let now = self.clock.now();
        let job = claim.job.job();
        let error = describe(&err);
        if err.kind() == ErrorKind::Internal && job.attempts() < claim.kind.max_attempts() {
            let at = now + retry_delay(job.id(), job.attempts());
            self.queue
                .retry(&claim.job, at, &clip_error(&error))
                .await?;
            refresh(&*self.keys, [job], at).await;
            tracing::warn!(error = %error, retry_at = %at, "the job failed; it will be tried again");
            return Ok(Outcome::Retried { at });
        }
        bury(
            &*self.queue,
            &*self.dead,
            &*self.keys,
            &claim.job,
            job.attempts(),
            &error,
            now,
        )
        .await?;
        tracing::error!(
            error = err.source().unwrap_or(&err),
            details = %error,
            "the job died; an admin can retry it"
        );
        Ok(Outcome::Dead)
    }
}

/// Keeps `job` as a dead job, dead at `now` after `tries` tries because of
/// `error`, then takes it out of the queue, and releases its unique key, if
/// it holds one. If its lease has run out and another claim holds it, the
/// dead job is forgotten again: the job is not dead, and the other claim's
/// try decides what becomes of it, and of its key.
pub(crate) async fn bury(
    queue: &dyn JobQueue,
    dead: &dyn DeadJobRepository,
    keys: &dyn UniqueKeys,
    job: &ClaimedJob,
    tries: u32,
    error: &str,
    now: Timestamp,
) -> Result<(), AppError> {
    // Kept before it leaves the queue: if taking it out fails, it is
    // claimed and dies again, but it is never lost.
    let record = DeadJob::new(job.job(), tries, error, now);
    dead.insert(&record).await?;
    if !queue.complete(job).await? {
        // Only this death: if the other claim's try killed the job too, it
        // kept a dead job of its own in place of this one, which stays.
        dead.forget(&record).await?;
        tracing::warn!("the job's lease ran out before it died; another worker holds it");
        return Ok(());
    }
    if let Some(key) = job.job().unique_key() {
        release(keys, job.job(), key).await;
    }
    Ok(())
}

/// Why a try failed, for admins and the logs: the error's code and
/// message, then each of its causes.
fn describe(err: &AppError) -> String {
    let mut text = err.code().to_owned();
    if err.kind() != ErrorKind::Internal {
        // An internal error's message is only "internal error".
        text.push_str(": ");
        text.push_str(err.message());
    }
    let mut cause = err.source();
    while let Some(source) = cause {
        text.push_str(": ");
        text.push_str(&source.to_string());
        cause = source.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kernel::{
        TimeDelta,
        testing::{ErrorEvent, TracedErrors},
    };

    use super::*;
    use crate::testing::{Jobs, at, enqueue, internal};

    #[tokio::test]
    async fn a_job_that_succeeds_is_done() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        let outcome = jobs
            .at(at(1))
            .finish_job
            .execute(&claims[0], Ok(()))
            .await
            .unwrap();

        assert_eq!(outcome, Outcome::Done);
        let later = jobs.at(at(86_400)).claim_jobs.execute(10).await.unwrap();
        assert!(later.is_empty() && jobs.dead_jobs().await.is_empty());
    }

    #[tokio::test]
    async fn an_internal_error_is_tried_again_after_a_wait() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        let outcome = jobs
            .at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("the store did not answer")))
            .await
            .unwrap();

        let Outcome::Retried { at: again } = outcome else {
            panic!("{outcome:?}")
        };
        let wait = again - at(1);
        assert!(
            (TimeDelta::milliseconds(7_500)..=TimeDelta::seconds(15)).contains(&wait),
            "{wait}"
        );
        let not_yet = again - TimeDelta::milliseconds(1);
        assert!(
            jobs.at(not_yet)
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
        let second = jobs.at(again).claim_jobs.execute(10).await.unwrap();
        assert_eq!(second[0].job().attempt(), 2);
    }

    #[tokio::test]
    async fn a_job_on_its_last_try_dies_of_any_error() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("down")))
            .await
            .unwrap();
        let second = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();

        let outcome = jobs
            .at(at(61))
            .finish_job
            .execute(&second[0], Err(internal("still down")))
            .await
            .unwrap();

        assert_eq!(outcome, Outcome::Dead, "DELETE_CONTENT allows 2 tries");
        let dead = jobs.dead_jobs().await;
        assert_eq!(
            (dead[0].attempts, dead[0].error.as_str(), dead[0].died_at),
            (2, "internal: still down", at(61))
        );
        assert!(
            jobs.at(at(86_400))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// What killed the job is the event's error, so that an error tracker
    /// files dead jobs by it: an internal error's cause, or the error
    /// itself. `details` holds the text that admins read.
    #[tokio::test]
    async fn a_dead_job_is_logged_with_what_killed_it_as_the_error() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("down")))
            .await
            .unwrap();
        let second = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();
        enqueue(&jobs, at(60)).await;
        let other = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();
        let traced = TracedErrors::start();

        jobs.at(at(61))
            .finish_job
            .execute(&second[0], Err(internal("still down")))
            .await
            .unwrap();
        let gone = AppError::not_found("files.not_found", "no file has that id");
        jobs.at(at(61))
            .finish_job
            .execute(&other[0], Err(gone))
            .await
            .unwrap();

        let died = |error: &str, details: &str| ErrorEvent {
            message: "the job died; an admin can retry it".to_owned(),
            errors: BTreeMap::from([("error".to_owned(), vec![error.to_owned()])]),
            fields: BTreeMap::from([("details".to_owned(), details.to_owned())]),
        };
        assert_eq!(
            traced.events(),
            [
                died("still down", "internal: still down"),
                died(
                    "no file has that id",
                    "files.not_found: no file has that id"
                ),
            ]
        );
    }

    #[tokio::test]
    async fn any_other_error_kills_the_job_at_once() {
        let jobs = Jobs::new();
        let id = enqueue(&jobs, at(0)).await;
        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        let outcome = jobs
            .at(at(1))
            .finish_job
            .execute(
                &claims[0],
                Err(AppError::not_found(
                    "files.not_found",
                    "no file has that id",
                )),
            )
            .await
            .unwrap();

        assert_eq!(outcome, Outcome::Dead);
        let dead = jobs.dead_jobs().await;
        assert_eq!(dead[0].id, id);
        assert_eq!(dead[0].attempts, 1);
        assert_eq!(dead[0].error, "files.not_found: no file has that id");
        assert_eq!(dead[0].payload, r#""files/1""#);
    }

    #[tokio::test]
    async fn a_try_whose_lease_ran_out_keeps_no_dead_job() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let stale = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        // Its lease runs out, and another worker claims the job.
        let current = jobs.at(at(10_000)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(current.len(), 1);

        jobs.at(at(10_001))
            .finish_job
            .execute(
                &stale[0],
                Err(AppError::not_found(
                    "files.not_found",
                    "no file has that id",
                )),
            )
            .await
            .unwrap();

        assert!(jobs.dead_jobs().await.is_empty(), "the other try holds it");
        jobs.at(at(10_002))
            .finish_job
            .execute(&current[0], Ok(()))
            .await
            .unwrap();
        assert!(
            jobs.at(at(20_000))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
