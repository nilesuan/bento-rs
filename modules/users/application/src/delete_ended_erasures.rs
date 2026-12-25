use std::{sync::Arc, time::Duration};

use kernel::{AppError, TimeDelta};
use users_domain::Erasures;

use crate::erase_user_data::settle;

/// Deletes the records of users' erasures that ended long enough ago to
/// refuse their ids no more (ADR 0094): as long after their end as
/// [`RegisterUser`](crate::RegisterUser) refuses an id, by the erasures'
/// store's own clock. No pass that this release queued erases for an
/// erasure that has ended, whether its record is kept or not, so deleting
/// one changes nothing but what the store holds. A record whose erasure
/// has not ended is kept, however old: its erasure has yet to finish.
///
/// Each run deletes at most [`Self::BATCH_SIZE`], so that no statement
/// holds its locks for long; `framework` runs it again while a batch is full,
/// and every hour. Only the system runs it, so it takes no actor (ADR
/// 0033). Several instances may run it at once: each deletes other rows.
#[derive(Clone)]
pub struct DeleteEndedErasures {
    erasures: Arc<dyn Erasures>,
    /// How long after an erasure has ended its record still refuses its id.
    settle: TimeDelta,
}

impl DeleteEndedErasures {
    /// The most records that a run deletes.
    pub const BATCH_SIZE: u32 = 1000;

    /// `longest_run` is the longest a request or a job may run, as
    /// [`RegisterUser`](crate::RegisterUser) gets it.
    pub fn new(erasures: Arc<dyn Erasures>, longest_run: Duration) -> Self {
        Self {
            erasures,
            settle: settle(longest_run),
        }
    }

    /// Returns how many records it deleted.
    pub async fn execute(&self) -> Result<u64, AppError> {
        self.erasures
            .forget_ended(self.settle, Self::BATCH_SIZE)
            .await
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Clock, Timestamp};
    use users_domain::{LastPass, UserId};
    use users_infrastructure::InMemoryUserRepository;
    use uuid::Uuid;

    use super::*;
    use crate::testing::ManualClock;

    /// The longest a request or a job may run, in these tests: the ids
    /// stay refused for two minutes after their erasures end.
    const LONGEST_RUN: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn deletes_only_the_records_of_erasures_that_ended_two_minutes_ago() {
        let clock = Arc::new(ManualClock::at(Timestamp::UNIX_EPOCH));
        let erasures = Arc::new(InMemoryUserRepository::with_clock(clock.clone()));
        let (ada, bob) = (
            UserId::from_uuid(Uuid::now_v7()),
            UserId::from_uuid(Uuid::now_v7()),
        );
        let hers = erasures
            .begin_erasure(ada, Uuid::now_v7(), clock.now(), None)
            .await
            .unwrap();
        let pass = Uuid::now_v7();
        assert!(
            erasures
                .set_latest_pass(ada, hers, pass, true)
                .await
                .unwrap()
        );
        assert!(
            erasures
                .end_erasure(ada, LastPass::Named(pass))
                .await
                .unwrap()
        );
        // His goes on.
        erasures
            .begin_erasure(bob, Uuid::now_v7(), clock.now(), None)
            .await
            .unwrap();
        let sweep = DeleteEndedErasures::new(erasures.clone(), LONGEST_RUN);

        clock.advance(TimeDelta::minutes(2) - TimeDelta::microseconds(1));
        assert_eq!(sweep.execute().await.unwrap(), 0, "her id is still refused");
        assert!(erasures.erasure(ada).await.unwrap().is_some());

        clock.advance(TimeDelta::microseconds(1));
        assert_eq!(sweep.execute().await.unwrap(), 1);
        assert_eq!(erasures.erasure(ada).await.unwrap(), None);
        clock.advance(TimeDelta::days(365));
        assert_eq!(sweep.execute().await.unwrap(), 0);
        assert!(
            erasures.erasure(bob).await.unwrap().is_some(),
            "one that has not ended stays, however old"
        );
    }
}
