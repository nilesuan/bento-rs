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
/// after. Once `files:SweepUnusedContent` is on for the system, which only
/// a rollout to everyone includes, the page removes the unused ones,
/// [`REMOVALS`] at most, and while it is off only counts them. It then
/// queues the next page, with the last key it looked at and what the pass
/// has counted. An empty page ends the pass, which logs what it counted:
/// numbers, never a key (ADR 0164).
///
/// A pass removes nothing until it has found a record for a content that
/// it listed: a database that names none of the store's contents, such as
/// a new one or another deployment's, would have every content taken for
/// unused. The page that finds the first record starts the pass over from
/// the first key, if the pages before it passed over unused contents, so
/// that those are removed too (ADR 0190). A pass that ends with unused
/// contents and no record found warns.
///
/// A page that fails, a removal included, is tried again as any job, from
/// where it began: the contents that it had removed are not listed again,
/// so the pass's count of removals leaves them out. A page that dies ends
/// that day's pass, and the next day's starts over.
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
            after: None,
            counts: Counts::default(),
            found_a_record: false,
        };
        let job = NewJob::new(SWEEP_UNUSED_CONTENT, &first)?
            .at(midnight)
            .unique_by(day);
        self.jobs.enqueue(job).await?;
        Ok(())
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

    /// Queues `pass`'s next page, unique by its day, whether it has found a
    /// record, and where the page starts: a page that runs twice queues the
    /// next once while it waits or runs. A pass that starts over goes
    /// through the same keys again, with jobs unique by keys of their own.
    async fn queue(&self, pass: &Pass) -> Result<(), AppError> {
        let after = pass.after.as_deref().unwrap_or_default();
        let key = format!("{}/{}/{after}", pass.day, pass.found_a_record);
        let job = NewJob::new(SWEEP_UNUSED_CONTENT, pass)?.unique_by(key);
        self.jobs.enqueue(job).await?;
        Ok(())
    }
}

#[async_trait]
impl JobHandler for SweepUnusedContent {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let pass: Pass = job.payload()?;
        let after = pass.after.as_deref().map(key_of).transpose()?;
        let removing = self
            .features
            .is_on(&Actor::system(), features::SWEEP_UNUSED_CONTENT)
            .await;
        let listed = self.blobs.list(after.as_ref(), PAGE).await?;
        let Some(last) = listed.last() else {
            pass.end(removing);
            return Ok(());
        };
        let named = self.named(&listed).await?;
        let found_a_record = pass.found_a_record || !named.is_empty();
        if removing && !pass.found_a_record && found_a_record && pass.counts.unused > 0 {
            // The pages before this one passed over unused contents, which
            // the pass may now remove: it starts over, counting afresh.
            let over = Pass {
                day: pass.day,
                after: None,
                counts: Counts::default(),
                found_a_record,
            };
            return self.queue(&over).await;
        }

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
                if removing && found_a_record {
                    self.blobs.delete(&blob.key).await?;
                    counts.removed += 1;
                    removed += 1;
                    if removed == REMOVALS {
                        looked_at = &blob.key;
                        break;
                    }
                }
            }
        }
        let next = Pass {
            day: pass.day,
            after: Some(looked_at.to_string()),
            counts,
            found_a_record,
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
    /// The last key that the pass has looked at: none on its first page,
    /// and on the page that starts it over.
    after: Option<String>,
    counts: Counts,
    /// Whether the pass has found a record for a content that it listed:
    /// until it has, it removes nothing.
    found_a_record: bool,
}

impl Pass {
    /// Logs what the pass counted, once it has gone through the store; a
    /// warning when it found unused contents and no record.
    fn end(&self, removing: bool) {
        let Counts {
            listed,
            not_files,
            used,
            young,
            unused,
            removed,
        } = self.counts;
        if unused > 0 && !self.found_a_record {
            tracing::warn!(
                day = %self.day,
                listed,
                not_files,
                used,
                young,
                unused,
                removed,
                removing,
                "the sweep of the contents that no file record names removed nothing: the files \
                 database names none of the contents in the store, so it may not be the store's"
            );
        } else {
            tracing::info!(
                day = %self.day,
                listed,
                not_files,
                used,
                young,
                unused,
                removed,
                removing,
                "the sweep of the contents that no file record names went through the store"
            );
        }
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
        /// store, which it logs once.
        fn ended(&self) -> Event {
            let mut ended = self.logged.events();
            assert_eq!(ended.len(), 1, "{ended:?}");
            ended.remove(0)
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
            after: None,
            counts: Counts::default(),
            found_a_record: false,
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
        assert_eq!(
            ended.counts(),
            "listed=5 not_files=2 used=1 young=1 unused=1 removed=0 removing=false"
        );
    }

    #[tokio::test]
    async fn once_the_feature_is_on_a_pass_removes_the_contents_that_no_record_names_a_day_after() {
        let harness = Harness::new();
        let used = harness.file().await;
        let unused = harness.unused().await;
        let page = harness.content("index.html").await;
        harness.clock.advance(TimeDelta::days(2) - grace());
        let just_old_enough = harness.unused().await;
        harness.clock.advance(TimeDelta::seconds(1));
        let young = harness.unused().await;
        harness.clock.set(at(STORED));

        harness.pass(&harness.sweep(true)).await;

        assert!(harness.holds(&used).await);
        assert!(harness.holds(&page).await, "not a file's: left alone");
        assert!(harness.holds(&young).await, "a second short of the grace");
        assert!(!harness.holds(&unused).await);
        assert!(
            !harness.holds(&just_old_enough).await,
            "the grace has passed"
        );
        assert_eq!(
            harness.ended().counts(),
            "listed=5 not_files=1 used=1 young=1 unused=2 removed=2 removing=true"
        );
    }

    #[tokio::test]
    async fn a_pass_goes_through_the_store_a_page_at_a_time() {
        let harness = Harness::new();
        harness.file().await;
        harness.unused_ones(2_499).await;

        let pages = harness.pass(&harness.sweep(false)).await;

        assert_eq!(pages, 4, "1,000, 1,000 and 500 contents, then none");
        assert_eq!(
            harness.ended().counts(),
            "listed=2500 not_files=0 used=1 young=0 unused=2499 removed=0 removing=false"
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
        let used = harness.file().await;
        let sweep = harness.sweep(true);
        harness.clock.advance(TimeDelta::days(2));
        sweep.schedule().await.unwrap();

        harness.run_next(&sweep).await.unwrap().unwrap();

        assert_eq!(
            harness.held(&unused).await,
            150,
            "the record after them lets the page remove its first 100"
        );
        let next = pass_of(&harness.jobs.enqueued()[1]);
        assert_eq!(next.after, Some(unused[99].to_string()));
        assert!(next.found_a_record);

        harness.run(&sweep).await;

        assert_eq!(harness.held(&unused).await, 0);
        assert!(harness.holds(&used).await);
        assert_eq!(
            harness.ended().counts(),
            "listed=251 not_files=0 used=1 young=0 unused=250 removed=250 removing=true",
            "each content counted once"
        );
    }

    #[tokio::test]
    async fn a_pass_removes_nothing_until_it_finds_a_record_and_then_starts_over() {
        let harness = Harness::new();
        let unused = harness.unused_ones(1_200).await;
        let used = harness.file().await;
        let sweep = harness.sweep(true);
        harness.clock.advance(TimeDelta::days(2));
        sweep.schedule().await.unwrap();

        harness.run_next(&sweep).await.unwrap().unwrap();
        harness.run_next(&sweep).await.unwrap().unwrap();

        assert_eq!(
            harness.held(&unused).await,
            1_200,
            "no record on the first page, nor removals on the page that finds one"
        );
        let over = pass_of(&harness.jobs.enqueued()[2]);
        assert_eq!(
            over,
            Pass {
                day: "2027-01-01".to_owned(),
                after: None,
                counts: Counts::default(),
                found_a_record: true,
            }
        );

        harness.run(&sweep).await;

        assert_eq!(harness.held(&unused).await, 0);
        assert!(harness.holds(&used).await);
        assert_eq!(
            harness.ended().counts(),
            "listed=1201 not_files=0 used=1 young=0 unused=1200 removed=1200 removing=true"
        );
    }

    #[tokio::test]
    async fn a_pass_that_finds_no_record_removes_nothing_and_warns() {
        let harness = Harness::new();
        let unused = harness.unused_ones(1_500).await;

        harness.pass(&harness.sweep(true)).await;

        assert_eq!(harness.held(&unused).await, 1_500);
        let ended = harness.ended();
        assert_eq!(ended.level, tracing::Level::WARN);
        assert_eq!(
            ended.counts(),
            "listed=1500 not_files=0 used=0 young=0 unused=1500 removed=0 removing=true"
        );
        assert!(
            !ended.text().contains(unused[0].as_str()),
            "no key is logged: {ended:?}"
        );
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
    async fn once_the_feature_is_turned_off_the_next_page_removes_nothing() {
        let harness = Harness::new();
        let unused = harness.unused_ones(300).await;
        harness.file().await;
        harness.clock.advance(TimeDelta::days(2));
        harness.sweep(true).schedule().await.unwrap();

        harness
            .run_next(&harness.sweep(true))
            .await
            .unwrap()
            .unwrap();
        harness.run(&harness.sweep(false)).await;

        assert_eq!(harness.held(&unused).await, 200);
        assert_eq!(
            harness.ended().counts(),
            "listed=301 not_files=0 used=1 young=0 unused=300 removed=100 removing=false"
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

        let err = harness.run_next(&sweep).await.unwrap().unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(harness.jobs.enqueued().len(), 1, "no next page");
        assert!(harness.holds(&unused).await);
        assert!(harness.logged.events().is_empty());
    }

    #[tokio::test]
    async fn a_page_whose_cursor_is_not_a_key_fails_for_good() {
        let harness = Harness::new();
        let sweep = harness.sweep(true);
        let pass = r#"{"day":"2026-12-30","after":"Not a key","counts":{"listed":0,"not_files":0,"used":0,"young":0,"unused":0,"removed":0},"found_a_record":false}"#;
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
