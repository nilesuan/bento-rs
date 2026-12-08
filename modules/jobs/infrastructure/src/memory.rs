use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError, RwLock},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use jobs_domain::{
    ChangeLog, ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, JobsError, Lease, QueuedJob,
};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest};
use tokio::sync::Mutex;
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
        let mut jobs = self.jobs.lock().await;
        // In place of one with the same id, and free of any claim that held
        // it, as in Postgres.
        jobs.insert(
            job.id(),
            Entry {
                job: job.clone(),
                lease: None,
            },
        );
        Ok(())
    }

    async fn claim(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError> {
        let mut jobs = self.jobs.lock().await;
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
        let mut jobs = self.jobs.lock().await;
        let id = job.job().id();
        if jobs.get(&id).is_some_and(|entry| holds(entry, job)) {
            jobs.remove(&id);
            return Ok(true);
        }
        Ok(false)
    }

    async fn keep_dead(
        &self,
        claim: &ClaimedJob,
        record: &DeadJob,
        dead: &dyn DeadJobRepository,
    ) -> Result<bool, AppError> {
        let jobs = self.jobs.lock().await;
        if !jobs
            .get(&claim.job().id())
            .is_some_and(|entry| holds(entry, claim))
        {
            return Ok(false);
        }
        dead.insert(record).await?;
        Ok(true)
    }

    async fn retry(
        &self,
        job: &ClaimedJob,
        run_at: DateTime<Utc>,
        error: &str,
    ) -> Result<(), AppError> {
        let mut jobs = self.jobs.lock().await;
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
        let mut jobs = self.jobs.lock().await;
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

/// [`DeadJobRepository`] and [`ChangeLog`] kept in memory, for tests and
/// for running the server without a database. Behaves like
/// [`PgDeadJobRepository`](crate::PgDeadJobRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryDeadJobRepository {
    /// The dead jobs, and the records of those admins retried or deleted,
    /// in one lock, so that a change and its record are saved together.
    state: Arc<RwLock<DeadJobs>>,
}

#[derive(Debug, Default)]
struct DeadJobs {
    jobs: BTreeMap<JobId, DeadJob>,
    changes: Vec<Change>,
}

#[async_trait]
impl DeadJobRepository for InMemoryDeadJobRepository {
    async fn insert(&self, job: &DeadJob) -> Result<(), AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let jobs = &mut state.jobs;
        jobs.insert(job.id(), job.clone());
        Ok(())
    }

    async fn find(&self, id: JobId) -> Result<Option<DeadJob>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let jobs = &state.jobs;
        Ok(jobs.get(&id).cloned())
    }

    async fn list(&self, kind: Option<&str>, page: PageRequest) -> Result<Page<DeadJob>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let jobs = &state.jobs;
        let of_kind = jobs
            .values()
            .filter(|job| kind.is_none_or(|kind| job.kind() == kind));
        // Newest first, in Postgres's order. Only the page's jobs are
        // copied.
        Ok(page
            .read(of_kind, |job| crate::postgres::sort_key(job))?
            .map(DeadJob::clone))
    }

    async fn delete(&self, id: JobId, change: &Change) -> Result<(), AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        if state.jobs.remove(&id).is_none() {
            return Err(JobsError::NotFound.into());
        }
        state.changes.push(change.clone());
        Ok(())
    }

    async fn forget(&self, job: &DeadJob) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let jobs = &mut state.jobs;
        // Match the identity as well as the stored time, as in Postgres.
        if jobs.get(&job.id()).is_some_and(|kept| {
            kept.death_id() == job.death_id() && kept.died_at() == job.died_at()
        }) {
            jobs.remove(&job.id());
            return Ok(true);
        }
        Ok(false)
    }

    async fn forget_retried(&self, job: &DeadJob, change: &Change) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        // Match the identity as well as the stored time, as in Postgres.
        let kept = state.jobs.get(&job.id()).is_some_and(|kept| {
            kept.death_id() == job.death_id() && kept.died_at() == job.died_at()
        });
        if kept {
            state.jobs.remove(&job.id());
        }
        state.changes.push(change.clone());
        Ok(kept)
    }

    async fn delete_died_before(
        &self,
        before: DateTime<Utc>,
        kept: &[&str],
        limit: u32,
    ) -> Result<u64, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let jobs = &mut state.jobs;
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

#[async_trait]
impl ChangeLog for InMemoryDeadJobRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let changes = state
            .changes
            .iter()
            .filter(|change| filter.matches(change))
            .cloned();
        page.read(changes, Change::sort_key)
    }
}
