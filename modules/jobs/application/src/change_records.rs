use std::sync::Arc;

use async_trait::async_trait;
use jobs_domain::ChangeLog;
use kernel::{AppError, Change, ChangeFilter, ChangeRecords, Page, PageRequest};

/// The records of what admins did with dead jobs, as the audit module reads
/// them for its one list (ADR 0047). It asks the authorizer nothing: the
/// audit module authorized its caller.
pub(crate) struct Records(pub(crate) Arc<dyn ChangeLog>);

#[async_trait]
impl ChangeRecords for Records {
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        self.0.list(filter, page.clone()).await
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Actor, Author};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{Jobs, at, kill};

    #[tokio::test]
    async fn the_audit_module_reads_what_admins_did_with_dead_jobs() {
        let jobs = Jobs::new();
        let (retried, deleted) = (kill(&jobs, at(0)).await, kill(&jobs, at(0)).await);
        let admin = Actor::user(Uuid::now_v7());
        let use_cases = jobs.at(at(60));
        use_cases
            .retry_dead_job
            .execute(&admin, retried)
            .await
            .unwrap();
        use_cases
            .delete_dead_job
            .execute(&admin, deleted)
            .await
            .unwrap();

        let listed = use_cases
            .change_records()
            .list_changes(&ChangeFilter::default(), &PageRequest::first(10).unwrap())
            .await
            .unwrap();

        let actions: Vec<_> = listed
            .items()
            .iter()
            .map(|record| (record.by, record.action.as_str()))
            .collect();
        assert_eq!(
            actions,
            [
                (Author::of(&admin), "jobs:DeleteDeadJob"),
                (Author::of(&admin), "jobs:RetryDeadJob"),
            ],
            "the newest first"
        );
    }
}
