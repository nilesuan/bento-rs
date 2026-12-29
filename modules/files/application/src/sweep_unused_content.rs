use std::{collections::HashSet, sync::Arc};

use async_trait::async_trait;
use files_domain::{
    BlobKey, BlobStore, FileRepository, StoredBlob, features, jobs::SWEEP_UNUSED_CONTENT,
};
use kernel::{
    Actor, AppError, Clock, FeatureFlags, Job, JobHandler, Jobs, NewJob, SecondsFormat, TimeDelta,
    Timestamp,
};
use serde::{Deserialize, Serialize};

/// How many contents a page lists: as many as S3 lists in one request, and
/// as many keys as [`FileRepository::existing_keys`] takes.
pub const PAGE: u32 = 1_000;

/// How many contents a page removes at most. A page with more ends at its
/// last removal, and the next lists from there: each job stays well within
/// its time, and once the feature is turned off, no more than these go.
pub const REMOVALS: u64 = 100;

/// Seconds in a day: a pass runs at each 00:00 UTC.
const DAY: i64 = 86_400;

/// Runs the `files:SweepUnusedContent` jobs, each a page of a pass over the
/// blob store, and queues the first page of each day's pass
/// ([`schedule`](Self::schedule)). Only the system runs it, from the
/// retention sweeper and the worker (ADR 0033).
///
/// A page lists the next [`PAGE`] contents in the store and asks which of
/// them a file record names. A content whose key is not a file's id is left
/// alone. One that a record names is used. One that no record names is
/// young while it was stored less than the grace period ago, and unused
/// after. The page then queues the next, with the last key it looked at
/// and what the pass has counted. An empty page ends the pass, which logs
/// what it counted: numbers, never a key (ADR 0164).
///
/// Each day's pass counts the whole store first, and removes nothing. Then,
/// if it counted unused contents, `files:SweepUnusedContent` is on, and the
/// files database names at least as many of the store's files' contents as
/// it does not, a second pass goes through the store and removes the unused
/// ones: [`REMOVALS`] at most for each page, no more in all than the count
/// found, and none once the feature is off. Where the database names fewer,
/// as a new one or another deployment's would, the count warns, and nothing
/// is removed (ADR 0190).
///
/// A page that fails, since a removal did or since nothing can tell whether
/// the feature is on, is tried again as any job, from where it began: the
/// contents that it had removed are not listed again, so the pass's count of
/// removals leaves them out. A page that dies ends that day's pass, and the
/// next day's starts over.
#[derive(Clone)]
pub struct SweepUnusedContent {
    files: Arc<dyn FileRepository>,
    blobs: Arc<dyn BlobStore>,
    jobs: Arc<dyn Jobs>,
    features: Arc<dyn FeatureFlags>,
    clock: Arc<dyn Clock>,
    grace: TimeDelta,
}

impl SweepUnusedContent {
    /// `grace` is how long after the store took a content it is young:
    /// longer than an upload can take, from its content to its record.
    pub fn new(
        files: Arc<dyn FileRepository>,
        blobs: Arc<dyn BlobStore>,
        jobs: Arc<dyn Jobs>,
        features: Arc<dyn FeatureFlags>,
        clock: Arc<dyn Clock>,
        grace: TimeDelta,
    ) -> Self {
        Self {
            files,
            blobs,
            jobs,
            features,
            clock,
            grace,
        }
    }

    /// Queues the first page of the pass of the next 00:00 UTC, unique by
    /// that day's date: while the page waits or runs, it queues nothing.
    /// The retention sweeper of each instance calls it every hour, so the
    /// first to call it each day queues the next day's pass.
    pub async fn schedule(&self) -> Result<(), AppError> {
        let midnight = next_midnight(self.clock.now())?;
        let day = date_of(midnight);
        let first = Pass {
            day: day.clone(),
            to_remove: None,
            after: None,
            counts: Counts::default(),
        };
        let job = NewJob::new(SWEEP_UNUSED_CONTENT, &first)?
            .at(midnight)
            .unique_by(day);
        self.jobs.enqueue(job).await?;
        Ok(())
    }

    /// Whether to remove contents. It fails when nothing can tell, and the
    /// page is tried again.
    async fn removing(&self) -> Result<bool, AppError> {
        self.features
            .check(&Actor::system(), features::SWEEP_UNUSED_CONTENT)
            .await
    }

    /// The keys of `listed` that a file record names.
    async fn named(&self, listed: &[StoredBlob]) -> Result<HashSet<BlobKey>, AppError> {
        let files: Vec<BlobKey> = listed
            .iter()
            .filter(|blob| blob.key.is_a_file_id())
            .map(|blob| blob.key.clone())
            .collect();
        if files.is_empty() {
            return Ok(HashSet::new());
        }
        Ok(self
            .files
            .existing_keys(&files)
            .await?
            .into_iter()
            .collect())
    }

    /// Queues `pass`'s next page, unique by its day, which pass it is, and
    /// where the page starts: a page that runs twice queues the next once
    /// while it waits or runs.
    async fn queue(&self, pass: &Pass) -> Result<(), AppError> {
        let which = if pass.to_remove.is_some() {
            "removal"
        } else {
            "count"
        };
        let after = pass.after.as_deref().unwrap_or_default();
        let key = format!("{}/{which}/{after}", pass.day);
        let job = NewJob::new(SWEEP_UNUSED_CONTENT, pass)?.unique_by(key);
        self.jobs.enqueue(job).await?;
        Ok(())
    }

    /// Ends `pass`, which has gone through the store. Once it has counted,
    /// queues the pass that removes, where it may. Then logs what it
    /// counted.
    async fn end(&self, pass: Pass) -> Result<(), AppError> {
        let removing = self.removing().await?;
        let Counts { used, unused, .. } = pass.counts;
        if pass.to_remove.is_some() {
            pass.removed(removing);
        } else if used < unused {
            pass.refused(removing);
        } else {
            if removing && unused > 0 {
                let removal = Pass {
                    day: pass.day.clone(),
                    to_remove: Some(unused),
                    after: None,
                    counts: Counts::default(),
                };
                self.queue(&removal).await?;
            }
            pass.counted(removing);
        }
        Ok(())
    }
}

#[async_trait]
impl JobHandler for SweepUnusedContent {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let pass: Pass = job.payload()?;
        let after = pass.after.as_deref().map(key_of).transpose()?;
        let listed = self.blobs.list(after.as_ref(), PAGE).await?;
        let Some(last) = listed.last() else {
            return self.end(pass).await;
        };
        // The pass that removes asks for the feature at each page: once it
        // is off, the next page removes nothing.
        let mut may_remove = match pass.to_remove {
            Some(most) if self.removing().await? => most.saturating_sub(pass.counts.removed),
            _ => 0,
        };
        let named = self.named(&listed).await?;
        let now = self.clock.now();
        let mut counts = pass.counts;
        let mut looked_at = &last.key;
        let mut removed = 0;
        for blob in &listed {
            counts.listed += 1;
            if !blob.key.is_a_file_id() {
                counts.not_files += 1;
            } else if named.contains(&blob.key) {
                counts.used += 1;
            } else if now.signed_duration_since(blob.stored_at) < self.grace {
                counts.young += 1;
            } else {
                counts.unused += 1;
                if may_remove > 0 {
                    self.blobs.delete(&blob.key).await?;
                    counts.removed += 1;
                    may_remove -= 1;
                    removed += 1;
                    if removed == REMOVALS {
                        looked_at = &blob.key;
                        break;
                    }
                }
            }
        }
        let next = Pass {
            after: Some(looked_at.to_string()),
            counts,
            ..pass
        };
        self.queue(&next).await
    }
}

/// What a `files:SweepUnusedContent` job carries: its pass, where its page
/// starts, and what the pass has counted before it. Keys of contents, and
/// no more: they are files' ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pass {
    /// The day of the pass, as `2026-12-30`.
    day: String,
    /// None on the pass that counts. On the pass that removes, how many
    /// unused contents the count found: it removes no more.
    to_remove: Option<u64>,
    /// The last key that the pass has looked at: none on its first page.
    after: Option<String>,
    counts: Counts,
}

impl Pass {
    /// Logs what the pass that counts found, where the pass that removes
    /// follows if `removing` and it found unused contents.
    fn counted(&self, removing: bool) {
        let Counts {
            listed,
            not_files,
            used,
            young,
            unused,
            removed,
        } = self.counts;
        tracing::info!(
            day = %self.day,
            listed,
            not_files,
            used,
            young,
            unused,
            removed,
            removing,
            "the sweep of the contents that no file record names counted the store"
        );
    }

    /// Warns that the pass that counts found more unused contents than
    /// used ones, so that none is removed.
    fn refused(&self, removing: bool) {
        let Counts {
            listed,
            not_files,
            used,
            young,
            unused,
            removed,
        } = self.counts;
        tracing::warn!(
            day = %self.day,
            listed,
            not_files,
            used,
            young,
            unused,
            removed,
            removing,
            "the sweep of the contents that no file record names removes nothing: the files \
             database names fewer of the contents in the store than it does not, so it may not \
             be the store's"
        );
    }

    /// Logs what the pass that removes found and removed.
    fn removed(&self, removing: bool) {
        let Counts {
            listed,
            not_files,
            used,
            young,
            unused,
            removed,
        } = self.counts;
        tracing::info!(
            day = %self.day,
            listed,
            not_files,
            used,
            young,
            unused,
            removed,
            removing,
            "the sweep of the contents that no file record names went through the store again, \
             and removed those that it may"
        );
    }
}

/// What a pass counts, of the contents that it lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Counts {
    /// Every content listed.
    listed: u64,
    /// Those whose key is not a file's id, which it leaves alone.
    not_files: u64,
    /// Those that a record names.
    used: u64,
    /// Those that no record names, stored less than the grace period ago.
    young: u64,
    /// Those that no record names, stored longer ago.
    unused: u64,
    /// The unused ones that it removed.
    removed: u64,
}

/// The key that a page's payload names.
fn key_of(key: &str) -> Result<BlobKey, AppError> {
    BlobKey::parse(key).ok_or_else(|| {
        AppError::validation(
            "job.invalid_payload",
            format!("{key:?} is not the key of a file's content"),
        )
    })
}

/// The first 00:00 UTC after `now`.
fn next_midnight(now: Timestamp) -> Result<Timestamp, AppError> {
    now.timestamp()
        .div_euclid(DAY)
        .checked_add(1)
        .and_then(|days| days.checked_mul(DAY))
        .and_then(|seconds| Timestamp::from_timestamp(seconds, 0))
        .ok_or_else(|| AppError::internal(format!("no day follows {now}")))
}

/// The date of `midnight`, as `2026-12-30`.
fn date_of(midnight: Timestamp) -> String {
    let time = midnight.to_rfc3339_opts(SecondsFormat::Secs, true);
    match time.split_once('T') {
        Some((date, _)) => date.to_owned(),
        None => time,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        fmt,
        sync::{LazyLock, Mutex},
    };

    use files_domain::Content;
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{
        ErrorKind,
        testing::{FakeFeatures, FakeJobs},
    };
    use tracing::instrument::WithSubscriber;
    use uuid::Uuid;

    use super::*;
    use crate::testing::stored_file;

    /// When the contents of these tests are stored: 2026-12-29T10:00:00Z.
    const STORED: i64 = 1_798_538_400;

    /// A day, and the request timeout of the default settings.
    fn grace() -> TimeDelta {
        TimeDelta::days(1) + TimeDelta::seconds(30)
    }

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_timestamp(seconds, 0).unwrap()
    }

    /// What a queued page carries.
    fn pass_of(job: &NewJob) -> Pass {
        let job = Job::new(Uuid::now_v7(), job.kind(), job.payload(), 1, at(STORED));
        job.payload().unwrap()
    }

    /// A clock that tests move.
    struct Moving(Mutex<Timestamp>);

    impl Moving {
        fn advance(&self, by: TimeDelta) {
            let mut now = self.0.lock().unwrap();
            *now += by;
        }

        fn set(&self, to: Timestamp) {
            *self.0.lock().unwrap() = to;
        }
    }

    impl Clock for Moving {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap()
        }
    }

    /// A store, the records and a queue, all in memory, and what the sweep
    /// logged over them.
    struct Harness {
        files: Arc<InMemoryFileRepository>,
        blobs: Arc<InMemoryBlobStore>,
        jobs: Arc<FakeJobs>,
        clock: Arc<Moving>,
        /// How many of the queued jobs have run.
        ran: Mutex<usize>,
        logged: Logged,
    }

    impl Harness {
        /// Its clock at [`STORED`].
        fn new() -> Self {
            let clock = Arc::new(Moving(Mutex::new(at(STORED))));
            Self {
                files: Arc::default(),
                blobs: Arc::new(InMemoryBlobStore::with_clock(clock.clone())),
                jobs: Arc::new(FakeJobs::new()),
                clock,
                ran: Mutex::new(0),
                logged: Logged::default(),
            }
        }

        /// The sweep, with the feature on if `removing`.
        fn sweep(&self, removing: bool) -> SweepUnusedContent {
            self.sweep_of(self.blobs.clone(), removing)
        }

        /// The sweep of `blobs`, with the feature on if `removing`.
        fn sweep_of(&self, blobs: Arc<dyn BlobStore>, removing: bool) -> SweepUnusedContent {
            let features = if removing {
                FakeFeatures::on(&[features::SWEEP_UNUSED_CONTENT])
            } else {
                FakeFeatures::off()
            };
            self.sweep_asking(features, blobs)
        }

        fn sweep_asking(
            &self,
            features: FakeFeatures,
            blobs: Arc<dyn BlobStore>,
        ) -> SweepUnusedContent {
            SweepUnusedContent::new(
                self.files.clone(),
                blobs,
                self.jobs.clone(),
                Arc::new(features),
                self.clock.clone(),
                grace(),
            )
        }

        /// A content under `key`, stored now.
        async fn content(&self, key: &str) -> BlobKey {
            let key = BlobKey::parse(key).unwrap();
            let content = Content::from(b"hello".to_vec());
            self.blobs.put(&key, content).await.unwrap();
            key
        }

        /// A content that no record names, under a new file id.
        async fn unused(&self) -> BlobKey {
            self.content(&Uuid::now_v7().to_string()).await
        }

        /// `count` of them, in the order of their keys, which come before
        /// those of every file that a test makes.
        async fn unused_ones(&self, count: u128) -> Vec<BlobKey> {
            let mut keys = Vec::new();
            for id in 1..=count {
                keys.push(self.content(&Uuid::from_u128(id).to_string()).await);
            }
            keys
        }

        /// A file, record and content: the key of its content.
        async fn file(&self) -> BlobKey {
            let file = stored_file(&self.files, &self.blobs, Uuid::now_v7()).await;
            file.blob_key().clone()
        }

        /// `count` files: the keys of their contents.
        async fn files(&self, count: usize) -> Vec<BlobKey> {
            let mut keys = Vec::new();
            for _ in 0..count {
                keys.push(self.file().await);
            }
            keys
        }

        async fn holds(&self, key: &BlobKey) -> bool {
            self.blobs.get(key).await.unwrap().is_some()
        }

        /// Of `keys`, how many the store still holds.
        async fn held(&self, keys: &[BlobKey]) -> usize {
            let mut held = 0;
            for key in keys {
                held += usize::from(self.holds(key).await);
            }
            held
        }

        /// Runs the oldest job queued that has not run yet, if any.
        async fn run_next(&self, sweep: &SweepUnusedContent) -> Option<Result<(), AppError>> {
            let queued = {
                let mut ran = self.ran.lock().unwrap();
                let queued = self.jobs.enqueued().get(*ran).cloned()?;
                *ran += 1;
                queued
            };
            assert_eq!(queued.kind(), SWEEP_UNUSED_CONTENT);
            let job = Job::new(
                Uuid::now_v7(),
                queued.kind(),
                queued.payload(),
                1,
                Timestamp::UNIX_EPOCH,
            );
            let handled = sweep.handle(&job).with_subscriber(self.logged.subscriber());
            Some(handled.await)
        }

        /// Has the job that ran last run again, as after a failure.
        async fn run_again(&self, sweep: &SweepUnusedContent) -> Result<(), AppError> {
            *self.ran.lock().unwrap() -= 1;
            self.run_next(sweep).await.unwrap()
        }

        /// Runs the jobs queued, and those they queue, until none is left:
        /// how many ran.
        async fn run(&self, sweep: &SweepUnusedContent) -> usize {
            let mut runs = 0;
            while let Some(result) = self.run_next(sweep).await {
                result.unwrap();
                runs += 1;
                assert!(runs < 1_000, "a pass ends");
            }
            runs
        }

        /// Two days after the contents were stored, the day's pass, all of
        /// it: how many pages it took.
        async fn pass(&self, sweep: &SweepUnusedContent) -> usize {
            self.clock.advance(TimeDelta::days(2));
            sweep.schedule().await.unwrap();
            self.run(sweep).await
        }

        /// The line that the pass logged once it had gone through the
        /// store, where the count was all of it.
        fn ended(&self) -> Event {
            let mut ended = self.logged.events();
            assert_eq!(ended.len(), 1, "{ended:?}");
            ended.remove(0)
        }

        /// The lines that the pass logged once it had counted the store,
        /// and once it had gone through it again to remove.
        fn counted_and_removed(&self) -> (Event, Event) {
            let lines = self.logged.events();
            assert_eq!(lines.len(), 2, "{lines:?}");
            let [counted, removed] = [0, 1].map(|line| lines[line].clone());
            assert!(
                counted.message.ends_with("counted the store"),
                "{counted:?}"
            );
            assert!(
                removed.message.ends_with("removed those that it may"),
                "{removed:?}"
            );
            (counted, removed)
        }
    }

    #[tokio::test]
    async fn each_days_pass_is_queued_once_for_its_00_00_utc() {
        let harness = Harness::new();
        let sweep = harness.sweep(false);

        sweep.schedule().await.unwrap();
        harness.clock.advance(TimeDelta::hours(13));
        sweep.schedule().await.unwrap();
        harness.clock.set(at(STORED + 14 * 3_600));
        sweep.schedule().await.unwrap();

        let queued = harness.jobs.enqueued();
        let queued: Vec<_> = queued
            .iter()
            .map(|job| {
                let pass = pass_of(job);
                (job.run_at(), job.unique_key().map(str::to_owned), pass)
            })
            .collect();
        let first = |day: &str| Pass {
            day: day.to_owned(),
            to_remove: None,
            after: None,
            counts: Counts::default(),
        };
        assert_eq!(
            queued,
            [
                (
                    Some("2026-12-30T00:00:00Z".parse().unwrap()),
                    Some("2026-12-30".to_owned()),
                    first("2026-12-30"),
                ),
                (
                    Some("2026-12-31T00:00:00Z".parse().unwrap()),
                    Some("2026-12-31".to_owned()),
                    first("2026-12-31"),
                ),
            ],
            "at 10:00 and 23:00, the next day's; at 00:00, the day after"
        );
    }

    #[tokio::test]
    async fn while_the_feature_is_off_a_pass_only_counts() {
        let harness = Harness::new();
        let used = harness.file().await;
        let unused = harness.unused().await;
        let page = harness.content("index.html").await;
        let simple = harness.content(&Uuid::now_v7().simple().to_string()).await;
        harness
            .clock
            .advance(TimeDelta::days(2) - TimeDelta::seconds(1));
        let young = harness.unused().await;
        harness.clock.set(at(STORED));

        harness.pass(&harness.sweep(false)).await;

        for key in [&used, &unused, &page, &simple, &young] {
            assert!(harness.holds(key).await, "{key}");
        }
        let ended = harness.ended();
        assert_eq!(ended.level, tracing::Level::INFO);
        assert!(ended.message.ends_with("counted the store"), "{ended:?}");
        assert_eq!(
            ended.counts(),
            "listed=5 not_files=2 used=1 young=1 unused=1 removed=0 removing=false"
        );
    }

    #[tokio::test]
    async fn once_the_feature_is_on_a_pass_counts_then_removes_what_no_record_names_a_day_after() {
        let harness = Harness::new();
        let used = harness.files(2).await;
        let unused = harness.unused().await;
        let page = harness.content("index.html").await;
        harness.clock.advance(TimeDelta::days(2) - grace());
        let just_old_enough = harness.unused().await;
        harness.clock.advance(TimeDelta::seconds(1));
        let young = harness.unused().await;
        harness.clock.set(at(STORED));

        harness.pass(&harness.sweep(true)).await;

        assert_eq!(harness.held(&used).await, 2);
        assert!(harness.holds(&page).await, "not a file's: left alone");
        assert!(harness.holds(&young).await, "a second short of the grace");
        assert!(!harness.holds(&unused).await);
        assert!(
            !harness.holds(&just_old_enough).await,
            "the grace has passed"
        );
        let (counted, removed) = harness.counted_and_removed();
        assert_eq!(counted.level, tracing::Level::INFO);
        assert_eq!(
            counted.counts(),
            "listed=6 not_files=1 used=2 young=1 unused=2 removed=0 removing=true",
            "as many used as unused: the database is the store's"
        );
        assert_eq!(
            removed.counts(),
            "listed=6 not_files=1 used=2 young=1 unused=2 removed=2 removing=true"
        );
    }

    #[tokio::test]
    async fn a_pass_goes_through_the_store_a_page_at_a_time() {
        let harness = Harness::new();
        harness.files(1_300).await;
        harness.unused_ones(1_200).await;

        let pages = harness.pass(&harness.sweep(false)).await;

        assert_eq!(pages, 4, "1,000, 1,000 and 500 contents, then none");
        assert_eq!(
            harness.ended().counts(),
            "listed=2500 not_files=0 used=1300 young=0 unused=1200 removed=0 removing=false"
        );
        let keys: Vec<_> = harness
            .jobs
            .enqueued()
            .iter()
            .map(|job| job.unique_key().unwrap().to_owned())
            .collect();
        let mut distinct = keys.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), keys.len(), "{keys:?}");
    }

    #[tokio::test]
    async fn a_page_removes_100_contents_at_most_and_the_next_goes_on_from_the_last() {
        let harness = Harness::new();
        let unused = harness.unused_ones(250).await;
        let used = harness.files(260).await;
        let sweep = harness.sweep(true);
        harness.clock.advance(TimeDelta::days(2));
        sweep.schedule().await.unwrap();

        // The count: a page of 510 contents, then none.
        harness.run_next(&sweep).await.unwrap().unwrap();
        harness.run_next(&sweep).await.unwrap().unwrap();
        assert_eq!(harness.held(&unused).await, 250, "a count removes nothing");
        // The first page of the removal.
        harness.run_next(&sweep).await.unwrap().unwrap();

        assert_eq!(harness.held(&unused).await, 150);
        let next = pass_of(&harness.jobs.enqueued()[3]);
        assert_eq!(next.after, Some(unused[99].to_string()));
        assert_eq!(next.to_remove, Some(250), "what the count found");

        harness.run(&sweep).await;

        assert_eq!(harness.held(&unused).await, 0);
        assert_eq!(harness.held(&used).await, 260);
        let (_, removed) = harness.counted_and_removed();
        assert_eq!(
            removed.counts(),
            "listed=510 not_files=0 used=260 young=0 unused=250 removed=250 removing=true",
            "each content counted once"
        );
    }

    #[tokio::test]
    async fn a_pass_removes_nothing_where_the_database_names_fewer_contents_than_it_does_not() {
        // A database that names none of the store's contents.
        let none = Harness::new();
        let all = none.unused_ones(1_500).await;
        // A new database, through which one file was uploaded since: its
        // record comes after all of the store's older contents.
        let new = Harness::new();
        let old = new.unused_ones(1_200).await;
        new.file().await;
        // The least that it takes: three unused, and two used.
        let fewer = Harness::new();
        let three = fewer.unused_ones(3).await;
        fewer.files(2).await;

        for (harness, unused, counts) in [
            (
                &none,
                &all,
                "listed=1500 not_files=0 used=0 young=0 unused=1500 removed=0 removing=true",
            ),
            (
                &new,
                &old,
                "listed=1201 not_files=0 used=1 young=0 unused=1200 removed=0 removing=true",
            ),
            (
                &fewer,
                &three,
                "listed=5 not_files=0 used=2 young=0 unused=3 removed=0 removing=true",
            ),
        ] {
            harness.pass(&harness.sweep(true)).await;

            assert_eq!(harness.held(unused).await, unused.len());
            let ended = harness.ended();
            assert_eq!(ended.level, tracing::Level::WARN);
            assert_eq!(ended.counts(), counts);
            assert!(
                !ended.text().contains(unused[0].as_str()),
                "no key is logged: {ended:?}"
            );
            let removals = harness.jobs.enqueued();
            assert!(
                removals.iter().all(|job| pass_of(job).to_remove.is_none()),
                "no removal is queued"
            );
        }
    }

    #[tokio::test]
    async fn a_pass_over_an_empty_store_ends_at_its_first_page() {
        let harness = Harness::new();

        let pages = harness.pass(&harness.sweep(true)).await;

        assert_eq!(pages, 1);
        let ended = harness.ended();
        assert_eq!(ended.level, tracing::Level::INFO);
        assert_eq!(
            ended.counts(),
            "listed=0 not_files=0 used=0 young=0 unused=0 removed=0 removing=true"
        );
        assert_eq!(ended.fields["day"], "2027-01-01", "scheduled on 2026-12-31");
    }

    #[tokio::test]
    async fn a_removal_removes_no_more_than_its_count_found() {
        let harness = Harness::new();
        let unused = harness.unused_ones(300).await;
        harness.files(300).await;
        harness.clock.advance(TimeDelta::days(2));
        // A removal whose count found 150 unused contents, as where 150
        // more files have lost their records since.
        let removal = Pass {
            day: "2026-12-31".to_owned(),
            to_remove: Some(150),
            after: None,
            counts: Counts::default(),
        };
        let job = NewJob::new(SWEEP_UNUSED_CONTENT, &removal).unwrap();
        harness.jobs.enqueue(job).await.unwrap();

        harness.run(&harness.sweep(true)).await;

        assert_eq!(harness.held(&unused).await, 150);
        assert_eq!(
            harness.held(&unused[..150]).await,
            0,
            "the first in the store"
        );
        assert_eq!(
            harness.ended().counts(),
            "listed=600 not_files=0 used=300 young=0 unused=300 removed=150 removing=true",
            "100 on the first page, and 50 on the next"
        );
    }

    #[tokio::test]
    async fn once_the_feature_is_turned_off_the_next_page_removes_nothing() {
        let harness = Harness::new();
        let unused = harness.unused_ones(300).await;
        harness.files(300).await;
        harness.clock.advance(TimeDelta::days(2));
        let on = harness.sweep(true);
        on.schedule().await.unwrap();

        // The count, and the first page of the removal.
        for _ in 0..3 {
            harness.run_next(&on).await.unwrap().unwrap();
        }
        assert_eq!(harness.held(&unused).await, 200);
        harness.run(&harness.sweep(false)).await;

        assert_eq!(harness.held(&unused).await, 200);
        let (_, removed) = harness.counted_and_removed();
        assert_eq!(
            removed.counts(),
            "listed=600 not_files=0 used=300 young=0 unused=300 removed=100 removing=false"
        );
    }

    /// Off and unknown are not the same: turned off, the pass goes on and
    /// removes nothing, but a database that does not answer for a moment
    /// must not have that day's removals left out.
    #[tokio::test]
    async fn a_page_that_cannot_tell_whether_the_feature_is_on_is_tried_again() {
        let harness = Harness::new();
        harness.file().await;
        let unused = harness.unused().await;
        let on = harness.sweep(true);
        let unknown = harness.sweep_asking(FakeFeatures::unreadable(), harness.blobs.clone());
        harness.clock.advance(TimeDelta::days(2));
        on.schedule().await.unwrap();

        // The count asks only at its end.
        harness.run_next(&unknown).await.unwrap().unwrap();
        let end_of_the_count = harness.run_next(&unknown).await.unwrap();
        assert_eq!(end_of_the_count.unwrap_err().kind(), ErrorKind::Internal);
        assert_eq!(harness.jobs.enqueued().len(), 2, "no removal is queued");
        harness.run_again(&on).await.unwrap();

        let removal = harness.run_next(&unknown).await.unwrap();
        assert_eq!(removal.unwrap_err().kind(), ErrorKind::Internal);
        assert!(harness.holds(&unused).await);
        assert_eq!(harness.jobs.enqueued().len(), 3, "nor a next page");
        harness.run_again(&on).await.unwrap();
        harness.run(&on).await;

        assert!(!harness.holds(&unused).await);
        let (_, removed) = harness.counted_and_removed();
        assert_eq!(
            removed.counts(),
            "listed=2 not_files=0 used=1 young=0 unused=1 removed=1 removing=true"
        );
    }

    /// A store that takes contents and lists them, and cannot remove them.
    struct CannotRemove(Arc<InMemoryBlobStore>);

    #[async_trait]
    impl BlobStore for CannotRemove {
        async fn put(&self, key: &BlobKey, content: Content) -> Result<(), AppError> {
            self.0.put(key, content).await
        }

        async fn get(&self, key: &BlobKey) -> Result<Option<Content>, AppError> {
            self.0.get(key).await
        }

        async fn delete(&self, _: &BlobKey) -> Result<(), AppError> {
            Err(AppError::internal("the store does not answer"))
        }

        async fn list(
            &self,
            after: Option<&BlobKey>,
            limit: u32,
        ) -> Result<Vec<StoredBlob>, AppError> {
            self.0.list(after, limit).await
        }
    }

    #[tokio::test]
    async fn a_removal_that_fails_fails_its_page_which_is_tried_again_from_where_it_began() {
        let harness = Harness::new();
        harness.file().await;
        let unused = harness.unused().await;
        let sweep = harness.sweep_of(Arc::new(CannotRemove(harness.blobs.clone())), true);
        harness.clock.advance(TimeDelta::days(2));
        sweep.schedule().await.unwrap();
        // The count.
        harness.run_next(&sweep).await.unwrap().unwrap();
        harness.run_next(&sweep).await.unwrap().unwrap();

        let err = harness.run_next(&sweep).await.unwrap().unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(harness.jobs.enqueued().len(), 3, "no next page");
        assert!(harness.holds(&unused).await);
        let ended = harness.ended();
        assert!(
            ended.message.ends_with("counted the store"),
            "the removal logged nothing: {ended:?}"
        );
    }

    #[tokio::test]
    async fn a_page_whose_cursor_is_not_a_key_fails_for_good() {
        let harness = Harness::new();
        let sweep = harness.sweep(true);
        let pass = r#"{"day":"2026-12-30","to_remove":null,"after":"Not a key","counts":{"listed":0,"not_files":0,"used":0,"young":0,"unused":0,"removed":0}}"#;
        let job = Job::new(Uuid::now_v7(), SWEEP_UNUSED_CONTENT, pass, 1, at(STORED));

        let err = sweep.handle(&job).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Validation);
        assert_eq!(err.code(), "job.invalid_payload");
        assert!(harness.jobs.enqueued().is_empty());
    }

    /// An event logged where a [`Logged`] listened.
    #[derive(Debug, Clone)]
    struct Event {
        level: tracing::Level,
        message: String,
        fields: BTreeMap<String, String>,
    }

    impl Event {
        /// What the pass counted, as `listed=3 … removing=true`.
        fn counts(&self) -> String {
            let names = [
                "listed",
                "not_files",
                "used",
                "young",
                "unused",
                "removed",
                "removing",
            ];
            let counts = names.map(|name| format!("{name}={}", self.fields[name]));
            counts.join(" ")
        }

        /// Everything it says.
        fn text(&self) -> String {
            format!("{} {:?}", self.message, self.fields)
        }
    }

    /// The events logged in a future that has its
    /// [`subscriber`](Self::subscriber), in this crate.
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<Event>>>);

    /// Two subscribers that listen to everything, and keep nothing.
    /// `tracing` asks who listens to a call site once, as it is first
    /// reached, and keeps the answer. While the process has one subscriber,
    /// it asks only the thread that gets there, which may be another test's,
    /// without any: the event would then be lost to the test that looks for
    /// it. With these it asks them all.
    static LISTENERS: LazyLock<[tracing::Dispatch; 2]> =
        LazyLock::new(|| [(); 2].map(|()| tracing::Dispatch::new(Logged::default())));

    impl Logged {
        fn subscriber(&self) -> tracing::Dispatch {
            LazyLock::force(&LISTENERS);
            tracing::Dispatch::new(self.clone())
        }

        fn events(&self) -> Vec<Event> {
            self.0.lock().unwrap().clone()
        }
    }

    impl tracing::Subscriber for Logged {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            #[derive(Default)]
            struct Fields(BTreeMap<String, String>);

            impl tracing::field::Visit for Fields {
                fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                    self.0.insert(field.name().to_owned(), value.to_owned());
                }

                fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
                    self.0.insert(field.name().to_owned(), format!("{value:?}"));
                }
            }

            if !event.metadata().target().starts_with("files_application") {
                return;
            }
            let mut fields = Fields::default();
            event.record(&mut fields);
            let message = fields.0.remove("message").unwrap_or_default();
            self.0.lock().unwrap().push(Event {
                level: *event.metadata().level(),
                message,
                fields: fields.0,
            });
        }

        fn enter(&self, _: &tracing::span::Id) {}

        fn exit(&self, _: &tracing::span::Id) {}
    }
}
