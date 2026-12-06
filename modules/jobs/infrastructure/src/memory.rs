use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError, RwLock},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use jobs_domain::{
    ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, JobsError, Lease, QueuedJob,
};
use kernel::{AppError, Page, PageRequest};
use uuid::Uuid;

/// [`JobQueue`] kept in memory, for tests and for running the server
/// without a database. Behaves like [`PgJobQueue`](crate::PgJobQueue),
/// within one process.
#[derive(Debug, Clone, Default)]
pub struct InMemoryJobQueue {
    jobs: Arc<Mutex<BTreeMap<JobId, Entry>>>,
}

#[derive(Debug)]
struct Entry {
    job: QueuedJob,
    /// The claim that holds the job, if one does.
    lease: Option<Lease>,
}

#[async_trait]
impl JobQueue for InMemoryJobQueue {
    async fn push(&self, job: &QueuedJob) -> Result<(), AppError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        jobs.entry(job.id()).or_insert_with(|| Entry {
            job: job.clone(),
            lease: None,
        });
        Ok(())
    }

    async fn claim(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let mut due: Vec<(DateTime<Utc>, JobId)> = jobs
            .values()
            .filter(|entry| entry.job.run_at() <= now)
            .map(|entry| (entry.job.run_at(), entry.job.id()))
            .collect();
        due.sort();
        let lease = Lease::new(Uuid::now_v7().to_string());
        let mut claimed = Vec::new();
        for (_, id) in due.into_iter().take(limit as usize) {
            if let Some(entry) = jobs.get_mut(&id) {
                let job = &entry.job;
                entry.job = with(
                    job,
                    lease_until,
                    job.attempts() + 1,
                    job.last_error(),
                    job.passed_over_at(),
                );
                entry.lease = Some(lease.clone());
                claimed.push(ClaimedJob::new(entry.job.clone(), lease.clone()));
            }
        }
        Ok(claimed)
    }

    async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let id = job.job().id();
        if jobs.get(&id).is_some_and(|entry| holds(entry, job)) {
            jobs.remove(&id);
            return Ok(true);
        }
        Ok(false)
    }

    async fn retry(
        &self,
        job: &ClaimedJob,
        run_at: DateTime<Utc>,
        error: &str,
    ) -> Result<(), AppError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = jobs
            .get_mut(&job.job().id())
            .filter(|entry| holds(entry, job))
        {
            entry.job = with(&entry.job, run_at, entry.job.attempts(), Some(error), None);
            entry.lease = None;
        }
        Ok(())
    }

    async fn pass_over(
        &self,
        job: &ClaimedJob,
        run_at: DateTime<Utc>,
        since: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = jobs
            .get_mut(&job.job().id())
            .filter(|entry| holds(entry, job))
        {
            let job = &entry.job;
            // The claim counted a try, which this takes back.
            entry.job = with(
                job,
                run_at,
                job.attempts().saturating_sub(1),
                job.last_error(),
                Some(since),
            );
            entry.lease = None;
        }
        Ok(())
    }
}

/// Whether `job`'s claim still holds the job in `entry`.
fn holds(entry: &Entry, job: &ClaimedJob) -> bool {
    entry.lease.as_ref() == Some(job.lease())
}

/// `job`, due at `run_at` after `attempts` tries, the last of which failed
/// with `last_error`, and passed over since `passed_over_at`.
fn with(
    job: &QueuedJob,
    run_at: DateTime<Utc>,
    attempts: u32,
    last_error: Option<&str>,
    passed_over_at: Option<DateTime<Utc>>,
) -> QueuedJob {
    QueuedJob::restore(
        job.id(),
        job.kind().to_owned(),
        job.payload().to_owned(),
        run_at,
        attempts,
        job.enqueued_at(),
        last_error.map(str::to_owned),
        job.trace().map(str::to_owned),
        passed_over_at,
    )
}

/// [`DeadJobRepository`] kept in memory, for tests and for running the
/// server without a database. Behaves like
/// [`PgDeadJobRepository`](crate::PgDeadJobRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryDeadJobRepository {
    jobs: Arc<RwLock<BTreeMap<JobId, DeadJob>>>,
}

#[async_trait]
impl DeadJobRepository for InMemoryDeadJobRepository {
    async fn insert(&self, job: &DeadJob) -> Result<(), AppError> {
        let mut jobs = self.jobs.write().unwrap_or_else(PoisonError::into_inner);
        jobs.insert(job.id(), job.clone());
        Ok(())
    }

    async fn find(&self, id: JobId) -> Result<Option<DeadJob>, AppError> {
        let jobs = self.jobs.read().unwrap_or_else(PoisonError::into_inner);
        Ok(jobs.get(&id).cloned())
    }

    async fn list(&self, kind: Option<&str>, page: PageRequest) -> Result<Page<DeadJob>, AppError> {
        let jobs = self.jobs.read().unwrap_or_else(PoisonError::into_inner);
        let of_kind = jobs
            .values()
            .filter(|job| kind.is_none_or(|kind| job.kind() == kind));
        // Newest first, in Postgres's order. Only the page's jobs are
        // copied.
        Ok(page
            .read(of_kind, |job| crate::postgres::sort_key(job))?
            .map(DeadJob::clone))
    }

    async fn delete(&self, id: JobId) -> Result<(), AppError> {
        let mut jobs = self.jobs.write().unwrap_or_else(PoisonError::into_inner);
        match jobs.remove(&id) {
            Some(_) => Ok(()),
            None => Err(JobsError::NotFound.into()),
        }
    }

    async fn forget(&self, job: &DeadJob) -> Result<bool, AppError> {
        let mut jobs = self.jobs.write().unwrap_or_else(PoisonError::into_inner);
        // When it died says which death it is, as in Postgres.
        if jobs
            .get(&job.id())
            .is_some_and(|kept| kept.died_at() == job.died_at())
        {
            jobs.remove(&job.id());
            return Ok(true);
        }
        Ok(false)
    }

    async fn delete_died_before(
        &self,
        before: DateTime<Utc>,
        kept: &[&str],
        limit: u32,
    ) -> Result<u64, AppError> {
        let mut jobs = self.jobs.write().unwrap_or_else(PoisonError::into_inner);
        let mut old: Vec<(DateTime<Utc>, JobId)> = jobs
            .values()
            .filter(|job| job.died_at() < before && !kept.contains(&job.kind()))
            .map(|job| (job.died_at(), job.id()))
            .collect();
        old.sort_unstable();
        old.truncate(limit as usize);
        for (_, id) in &old {
            jobs.remove(id);
        }
        Ok(old.len() as u64)
    }
}
