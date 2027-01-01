use std::sync::Arc;

use jobs_domain::Schedules;
use kernel::{AppError, Clock, TimeDelta};

/// Says how long ago the last job of each schedule was queued. `framework`
/// exports it as a metric. Only the system asks, so it takes no actor (ADR
/// 0033).
#[derive(Clone)]
pub struct MeasureSchedules {
    schedules: Arc<dyn Schedules>,
    clock: Arc<dyn Clock>,
}

impl MeasureSchedules {
    pub fn new(schedules: Arc<dyn Schedules>, clock: Arc<dyn Clock>) -> Self {
        Self { schedules, clock }
    }

    /// Of the schedules of `kinds`, by name, those that are on and have had a
    /// job.
    pub async fn execute(&self, kinds: &[&str]) -> Result<Vec<(String, TimeDelta)>, AppError> {
        let now = self.clock.now();
        let queued = self.schedules.last_queued(kinds).await?;
        // Zero where the clock of the instance that queued it is ahead.
        Ok(queued
            .into_iter()
            .map(|(kind, at)| (kind, (now - at).max(TimeDelta::zero())))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use jobs_domain::Schedules as _;
    use kernel::Timestamp;
    use uuid::Uuid;

    use crate::testing::{Jobs, at};

    const SUMMARY: &str = "orders:SendDailySummary";
    const CLEANUP: &str = "orders:CloseUnpaid";

    #[tokio::test]
    async fn says_how_long_ago_the_last_job_of_each_schedule_was_queued() {
        let jobs = Jobs::new();
        let queued_at = async |kind, when: Option<Timestamp>| {
            let (time, by) = (at(0), Uuid::now_v7());
            let begun = jobs.schedules.claim(kind, time, by, time, time).await;
            begun.unwrap();
            let noted = jobs.schedules.note(kind, time, by, when).await;
            noted.unwrap();
        };
        let ago = async |seconds| {
            let measured = jobs.at(at(seconds)).measure_schedules;
            let ago = measured.execute(&[SUMMARY, CLEANUP]).await.unwrap();
            ago.into_iter()
                .map(|(kind, ago)| (kind, ago.num_seconds()))
                .collect::<Vec<_>>()
        };
        queued_at(CLEANUP, None).await;
        assert_eq!(ago(60).await, [], "none was queued yet");

        queued_at(SUMMARY, Some(at(10))).await;

        assert_eq!(ago(60).await, [(SUMMARY.to_owned(), 50)]);
        assert_eq!(
            ago(5).await,
            [(SUMMARY.to_owned(), 0)],
            "by a server whose clock is ahead"
        );
    }
}
