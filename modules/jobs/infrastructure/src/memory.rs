use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, PoisonError, RwLock},
};

use async_trait::async_trait;
use jobs_domain::{
    Backlog, ChangeLog, ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, JobsError, Lease,
    QueuedJob, Run, Schedules, TimeClaim, Turn, UniqueKey, UniqueKeys,
};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeDelta, Timestamp};
use uuid::Uuid;

use crate::wait::Wait;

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
    async fn push(&self, job: &QueuedJob) -> Result<bool, AppError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        // As in Postgres, a job already here under this id stays as it is.
        if jobs.contains_key(&job.id()) {
            return Ok(false);
        }
        jobs.insert(
            job.id(),
            Entry {
                job: job.clone(),
                lease: None,
            },
        );
        Ok(true)
    }

    async fn claim(
        &self,
        now: Timestamp,
        lease_until: Timestamp,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let mut due: Vec<(Timestamp, JobId)> = jobs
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
        run_at: Timestamp,
        error: &str,
    ) -> Result<(), AppError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = jobs
            .get_mut(&job.job().id())
            .filter(|entry| holds(entry, job))
        {
            // With what its try had it carry, as every queue stores it.
            let tried = job.job();
            entry.job = with(tried, run_at, tried.attempts(), Some(error), None);
            entry.lease = None;
        }
        Ok(())
    }

    async fn pass_over(
        &self,
        job: &ClaimedJob,
        run_at: Timestamp,
        since: Option<Timestamp>,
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
                since,
            );
            entry.lease = None;
        }
        Ok(())
    }

    async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError> {
        let jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        // A claimed job is due when its lease runs out, as in Postgres.
        let due: Vec<Timestamp> = jobs
            .values()
            .map(|entry| entry.job.run_at())
            .filter(|run_at| *run_at <= now)
            .collect();
        let first = due.iter().min();
        Ok(Backlog {
            due: due.len() as u64,
            longest_wait: Some(first.map_or(TimeDelta::zero(), |first| now - *first)),
        })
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
    run_at: Timestamp,
    attempts: u32,
    last_error: Option<&str>,
    passed_over_at: Option<Timestamp>,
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
    .with_unique_key(job.unique_key())
    .in_tenant(job.tenant())
}

/// [`UniqueKeys`] kept in memory, for tests and for running the server
/// without a database. Behaves like [`PgUniqueKeys`](crate::PgUniqueKeys):
/// the lock gives a key to one of the calls made at once.
#[derive(Debug, Clone, Default)]
pub struct InMemoryUniqueKeys {
    keys: Arc<Mutex<HashMap<(String, UniqueKey), Held>>>,
}

/// What holds a key of a kind: a job, queued or about to be, until the key
/// expires.
#[derive(Debug, Clone, Copy)]
struct Held {
    job: JobId,
    queued: bool,
    expires_at: Timestamp,
}

impl InMemoryUniqueKeys {
    /// Gives `key` to `job` if it is free, and returns what holds it then.
    fn take_if_free(
        &self,
        kind: &str,
        key: UniqueKey,
        job: JobId,
        now: Timestamp,
        until: Timestamp,
    ) -> Held {
        let taken = Held {
            job,
            queued: false,
            expires_at: until,
        };
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        let held = keys.entry((kind.to_owned(), key)).or_insert(taken);
        if held.expires_at <= now {
            *held = taken;
        }
        *held
    }
}

#[async_trait]
impl UniqueKeys for InMemoryUniqueKeys {
    async fn take(
        &self,
        kind: &str,
        key: UniqueKey,
        job: JobId,
        now: Timestamp,
        until: Timestamp,
    ) -> Result<JobId, AppError> {
        let mut wait = Wait::new();
        loop {
            // The other job's key may expire meanwhile.
            let held = self.take_if_free(kind, key, job, now + wait.so_far(), until);
            if held.job == job || held.queued {
                return Ok(held.job);
            }
            wait.for_the_queuing_of(held.job).await?;
        }
    }

    async fn refresh(
        &self,
        held: &[(&str, UniqueKey, JobId)],
        until: Timestamp,
    ) -> Result<(), AppError> {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        for (kind, key, job) in held {
            if let Some(held) = keys
                .get_mut(&((*kind).to_owned(), *key))
                .filter(|held| held.job == *job)
            {
                held.queued = true;
                held.expires_at = held.expires_at.max(until);
            }
        }
        Ok(())
    }

    async fn release(&self, held: &[(&str, UniqueKey, JobId)]) -> Result<(), AppError> {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        for (kind, key, job) in held {
            let slot = ((*kind).to_owned(), *key);
            if keys.get(&slot).is_some_and(|held| held.job == *job) {
                keys.remove(&slot);
            }
        }
        Ok(())
    }

    async fn delete_expired_before(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        let mut expired: Vec<_> = keys
            .iter()
            .filter(|(_, held)| held.expires_at < before)
            .map(|(slot, held)| (held.expires_at, slot.clone()))
            .collect();
        expired.sort_by_key(|(at, _)| *at);
        expired.truncate(limit as usize);
        for (_, slot) in &expired {
            keys.remove(slot);
        }
        Ok(expired.len() as u64)
    }

    async fn give_up(&self, kind: &str, key: UniqueKey, job: JobId) -> Result<(), AppError> {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = (kind.to_owned(), key);
        if keys
            .get(&slot)
            .is_some_and(|held| held.job == job && !held.queued)
        {
            keys.remove(&slot);
        }
        Ok(())
    }
}

/// [`Schedules`] kept in memory, for tests and for running the server without
/// a database. Behaves like [`PgSchedules`](crate::PgSchedules), within one
/// process, but for the check of an instance's clock: there is only one.
#[derive(Debug, Clone, Default)]
pub struct InMemorySchedules {
    /// By the name of the kind of job.
    schedules: Arc<Mutex<BTreeMap<String, Progress>>>,
}

/// How far a schedule has come, and which run of it goes.
#[derive(Debug)]
struct Progress {
    done_until: Timestamp,
    queued_at: Option<Timestamp>,
    /// Who is queuing its next job, and until when.
    claim: Option<(Uuid, Timestamp)>,
    /// The last of its own jobs that began, and until which time it stands for
    /// all of them.
    begun: Option<(JobId, Timestamp)>,
    /// The run that goes, and until when.
    run: Option<(Uuid, Timestamp)>,
}

impl Progress {
    /// Of a schedule that nothing was queued for yet.
    fn done(until: Timestamp) -> Self {
        Self {
            done_until: until,
            queued_at: None,
            claim: None,
            begun: None,
            run: None,
        }
    }

    fn end_claim(&mut self, by: Uuid) {
        self.claim = self.claim.filter(|(holder, _)| *holder != by);
    }

    /// Begins `run`, if it may at `now`, until `until`.
    fn begin(&mut self, run: Run, now: Timestamp, until: Timestamp) -> Turn {
        let last = self.begun.filter(|_| run.queued_at.is_some());
        if let Some((job, stands_until)) = last
            && job != run.job
            && stands_until >= run.time
        {
            return Turn::StoodFor(job);
        }
        if self.run.is_some_and(|(_, until)| until > now) {
            return Turn::Busy;
        }
        self.run = Some((run.id, until));
        let Some(queued_at) = run.queued_at else {
            return Turn::Begun(run.time);
        };
        // Else it was turned off since the job was queued, which then says
        // nothing of when it last had one.
        if self.done_until < run.time || self.queued_at.is_some() {
            self.queued_at = self.queued_at.max(Some(queued_at));
        }
        self.done_until = self.done_until.max(run.time);
        let time = match last {
            Some((job, stands_until)) if job == run.job => stands_until,
            _ => self.done_until,
        };
        self.begun = Some((run.job, time));
        Turn::Begun(time)
    }
}

#[async_trait]
impl Schedules for InMemorySchedules {
    async fn claim(
        &self,
        kind: &str,
        time: Timestamp,
        by: Uuid,
        now: Timestamp,
        hold: TimeDelta,
    ) -> Result<TimeClaim, AppError> {
        let mut schedules = self
            .schedules
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let progress = schedules
            .entry(kind.to_owned())
            .or_insert_with(|| Progress::done(now));
        if progress.done_until >= time {
            return Ok(TimeClaim::Done(progress.done_until));
        }
        if progress
            .claim
            .is_some_and(|(holder, until)| holder != by && until > now)
        {
            return Ok(TimeClaim::Held);
        }
        progress.claim = Some((by, now + hold));
        Ok(TimeClaim::Taken)
    }

    async fn note(
        &self,
        kind: &str,
        time: Timestamp,
        by: Uuid,
        queued_at: Option<Timestamp>,
    ) -> Result<(), AppError> {
        let mut schedules = self
            .schedules
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(progress) = schedules.get_mut(kind) {
            progress.done_until = progress.done_until.max(time);
            progress.queued_at = progress.queued_at.max(queued_at);
            progress.end_claim(by);
        }
        Ok(())
    }

    async fn release(&self, kind: &str, by: Uuid) -> Result<(), AppError> {
        let mut schedules = self
            .schedules
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(progress) = schedules.get_mut(kind) {
            progress.end_claim(by);
        }
        Ok(())
    }

    async fn pass(&self, kind: &str, time: Timestamp) -> Result<(), AppError> {
        let mut schedules = self
            .schedules
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let progress = schedules
            .entry(kind.to_owned())
            .or_insert_with(|| Progress::done(time));
        if progress.done_until < time {
            progress.done_until = time;
            progress.queued_at = None;
        }
        Ok(())
    }

    async fn begin_run(
        &self,
        kind: &str,
        run: Run,
        now: Timestamp,
        hold: TimeDelta,
    ) -> Result<Turn, AppError> {
        let mut schedules = self
            .schedules
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let progress = schedules.entry(kind.to_owned()).or_insert_with(|| {
            // A job of its own shows that it had come that far.
            Progress {
                queued_at: run.queued_at,
                ..Progress::done(run.queued_at.map_or(now, |_| run.time))
            }
        });
        Ok(progress.begin(run, now, now + hold))
    }

    async fn end_run(&self, kind: &str, id: Uuid) -> Result<(), AppError> {
        let mut schedules = self
            .schedules
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(progress) = schedules.get_mut(kind) {
            progress.run = progress.run.filter(|(goes, _)| *goes != id);
        }
        Ok(())
    }

    async fn last_queued(&self, kinds: &[&str]) -> Result<Vec<(String, Timestamp)>, AppError> {
        let schedules = self
            .schedules
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(kinds
            .iter()
            .filter_map(|kind| {
                let queued_at = schedules.get(*kind)?.queued_at?;
                Some(((*kind).to_owned(), queued_at))
            })
            .collect())
    }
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

    async fn is_dead(&self, id: JobId) -> Result<bool, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.jobs.contains_key(&id))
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

    async fn count(&self) -> Result<u64, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.jobs.len() as u64)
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

    async fn forget_retried(&self, job: &DeadJob, change: &Change) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        // When it died says which death it is, as in Postgres.
        let kept = state
            .jobs
            .get(&job.id())
            .is_some_and(|kept| kept.died_at() == job.died_at());
        if kept {
            state.jobs.remove(&job.id());
        }
        state.changes.push(change.clone());
        Ok(kept)
    }

    async fn delete_died_before(
        &self,
        before: Timestamp,
        kept: &[&str],
        limit: u32,
    ) -> Result<u64, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let jobs = &mut state.jobs;
        let mut old: Vec<(Timestamp, JobId)> = jobs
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
