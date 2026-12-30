//! What one claim waits for, and how far it goes past the jobs that do not
//! open (ADR 0184), so that neither holds up the jobs that do, however many
//! there are.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use kernel::{AppError, TimeDelta, Timestamp};
use platform::crypto::{ModuleKeys, Opener};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{keys::Closed, message::Body};

/// How long a broker may take to keep a job that does not open, sent again.
const SENT_AGAIN_WITHIN: Duration = Duration::from_secs(2);

/// For how long a claim takes others in place of jobs that no instance opens.
/// Those that it holds wait for its end meanwhile. A worker whose claim brings
/// none claims again after a second, so after this one it does at once.
const PASSES_FOR: Duration = Duration::from_secs(1);

/// For how long a queue claims nothing once it met a job that only another
/// instance opens.
const LEFT_FOR: TimeDelta = TimeDelta::seconds(10);

/// Whether what is due opens on other instances alone, by the last claim that
/// found a job, as where this one lacks the newest root key. A clone knows the
/// same.
///
/// A worker that runs none of its jobs is never busy. So it would claim more
/// than those that run them, and put each off for a minute, time and again. Its
/// queue therefore claims nothing for [`LEFT_FOR`], and one job after that,
/// until it opens one.
#[derive(Debug, Clone, Default)]
pub(crate) struct LeftToOthers(Arc<Mutex<Option<Timestamp>>>);

impl LeftToOthers {
    /// How many jobs a claim at `now` takes, for a worker with `limit` places.
    pub(crate) fn places(&self, now: Timestamp, limit: u32) -> u32 {
        match *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(until) if now < until => 0,
            Some(_) => limit.min(1),
            None => limit,
        }
    }

    /// What a claim at `now` found: whether it `met` a job that only another
    /// instance opens, and otherwise how many it `took`.
    pub(crate) fn learn(&self, now: Timestamp, met: bool, took: usize) {
        let mut until = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if met {
            *until = Some(now + LEFT_FOR);
        } else if took > 0 {
            *until = None;
        }
    }
}

/// What a claim waits for once at most, however many of its jobs need it, as
/// those that it has taken wait for it in turn; and the jobs that it passed.
pub(crate) struct Patience<'a> {
    keys: &'a ModuleKeys,
    /// The versions of the key that could not be read.
    unread: BTreeSet<i32>,
    /// Whether there was no version to write a message with.
    unwritten: bool,
    /// Whether the broker did not say within [`SENT_AGAIN_WITHIN`] that it
    /// kept a job.
    silent: bool,
    /// Whether it met a job that only another instance opens.
    pub(crate) met_others: bool,
    /// The jobs that no instance opens, and that were set aside.
    passed: BTreeSet<Uuid>,
    /// Until when others take their place.
    passes_until: Option<Instant>,
}

impl<'a> Patience<'a> {
    /// That of a claim which begins. `keys` open what its jobs carry.
    pub(crate) fn new(keys: &'a ModuleKeys) -> Self {
        Self {
            keys,
            unread: BTreeSet::new(),
            unwritten: false,
            silent: false,
            met_others: false,
            passed: BTreeSet::new(),
            passes_until: None,
        }
    }

    pub(crate) fn keys(&self) -> &'a ModuleKeys {
        self.keys
    }

    /// What opens the values that `version` of the key encrypted.
    pub(crate) async fn opener(&mut self, version: Option<i32>) -> Result<Opener, Closed> {
        if let Some(version) = version.filter(|version| self.unread.contains(version)) {
            return Err(Closed::here(AppError::internal(format!(
                "version {version} of the module's key could not be read for a job before it"
            ))));
        }
        self.keys.to_read([version]).await.map_err(|error| {
            self.unread.extend(version);
            Closed::here(error)
        })
    }

    /// `body`, whose job came before its time, for a new message: written as
    /// this instance writes one now, or `as_it_is` while it cannot read the
    /// key. Else the job would lose a try each time that it came.
    pub(crate) async fn anew(&mut self, body: &Body, as_it_is: Vec<u8>) -> Vec<u8> {
        if self.unwritten {
            return as_it_is;
        }
        match body.to_message(self.keys).await {
            Ok(message) => message.into_bytes(),
            Err(error) => {
                tracing::debug!(error = ?error, "a job that came early is sent on as it is");
                self.unwritten = true;
                as_it_is
            }
        }
    }

    /// What `sending` a job again that does not open answers, or an error
    /// where the broker does not say in time that it kept it. It may keep it
    /// after all: the job is then there twice.
    pub(crate) async fn sent(
        &mut self,
        sending: impl Future<Output = Result<(), AppError>>,
    ) -> Result<(), AppError> {
        if !self.silent {
            match tokio::time::timeout(SENT_AGAIN_WITHIN, sending).await {
                Ok(sent) => return sent,
                Err(_) => self.silent = true,
            }
        }
        Err(AppError::internal(format!(
            "the broker did not say within {}s that it kept a job of this claim",
            SENT_AGAIN_WITHIN.as_secs()
        )))
    }

    /// Whether the claim takes another job in place of `id`, which no instance
    /// opens and which was set aside: for [`PASSES_FOR`] from the first one
    /// on, once that has waited for the key and the broker. Not where the
    /// claim has met it before, as where the broker's clock runs ahead and
    /// hands it straight back: the claim would go round the same ones. One
    /// that others may open takes its place in the claim, and never comes
    /// here.
    pub(crate) fn passes(&mut self, id: Uuid) -> bool {
        let now = Instant::now();
        let until = *self.passes_until.get_or_insert(now + PASSES_FOR);
        self.passed.insert(id) && now < until
    }
}

#[cfg(test)]
mod tests {
    use platform::testing::module_keys_without_a_database;

    use super::*;
    use crate::ENCRYPTED;

    fn keys() -> ModuleKeys {
        module_keys_without_a_database("jobs", ENCRYPTED)
    }

    /// Else each job of a claim that does not open would hold up the others
    /// for as long, and a connection that the broker holds up would keep a
    /// copy of each.
    #[tokio::test(start_paused = true)]
    async fn a_claim_waits_for_a_broker_that_does_not_keep_a_job_once() {
        let keys = keys();
        let mut patience = Patience::new(&keys);
        let refused = async { Err(AppError::internal("the queue is full")) };
        patience.sent(refused).await.expect_err("it says so");
        patience.sent(async { Ok(()) }).await.expect("it goes on");
        let started = Instant::now();

        let silent = patience.sent(std::future::pending()).await;

        silent.expect_err("nobody answers");
        assert_eq!(started.elapsed(), SENT_AGAIN_WITHIN);
        let next = async { panic!("it is not sent") };
        patience.sent(next).await.expect_err("it goes back");
        assert_eq!(started.elapsed(), SENT_AGAIN_WITHIN, "without a wait");
    }

    /// Else a worker that lacks the key would take most jobs from those that
    /// have it, or none any more once it has it too.
    #[test]
    fn a_queue_leaves_the_jobs_that_others_open_to_them() {
        let queue = LeftToOthers::default();
        let start = Timestamp::UNIX_EPOCH;
        let after = |seconds| start + TimeDelta::seconds(seconds);
        assert_eq!(queue.places(start, 8), 8);

        queue.clone().learn(start, true, 3);

        assert_eq!(queue.places(after(9), 8), 0);
        assert_eq!(queue.places(after(10), 8), 1);
        assert_eq!(queue.places(after(10), 0), 0);
        queue.learn(after(10), false, 0);
        assert_eq!(queue.places(after(11), 8), 1, "nothing was there");
        queue.learn(after(11), true, 0);
        assert_eq!(queue.places(after(20), 8), 0, "it still lacks the key");
        queue.learn(after(21), false, 1);
        assert_eq!(queue.places(after(22), 8), 8);
    }

    /// Else those that do not open would take the places of those that do,
    /// or a claim that finds no others would never end.
    #[tokio::test(start_paused = true)]
    async fn a_claim_passes_jobs_that_do_not_open_for_a_second_and_each_once() {
        let keys = keys();
        let mut patience = Patience::new(&keys);
        // What the first waits for is not on this time.
        tokio::time::advance(Duration::from_secs(5)).await;
        let first = Uuid::now_v7();

        assert!(patience.passes(first));
        for _ in 0..1_000 {
            assert!(patience.passes(Uuid::now_v7()));
        }
        assert!(!patience.passes(first), "it came straight back");

        tokio::time::advance(PASSES_FOR - Duration::from_millis(1)).await;
        assert!(patience.passes(Uuid::now_v7()));
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(!patience.passes(Uuid::now_v7()), "its time is up");
    }
}
