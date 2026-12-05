use std::sync::Arc;

use jobs_domain::{
    DeadJobRepository, JobId, JobsError,
    authorization::{self, DELETE_DEAD_JOB, GET_DEAD_JOB, on_dead_job},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

/// Forgets a dead job without running it. Needs `jobs:DeleteDeadJob` on
/// `urn:bento::jobs:dead-job/<id>`, with its `jobs:Kind`.
#[derive(Clone)]
pub struct DeleteDeadJob {
    authorizer: Arc<dyn Authorizer>,
    dead: Arc<dyn DeadJobRepository>,
}

impl DeleteDeadJob {
    pub fn new(authorizer: Arc<dyn Authorizer>, dead: Arc<dyn DeadJobRepository>) -> Self {
        Self { authorizer, dead }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<(), AppError> {
        let id = JobId::from_uuid(id);
        let job = self.dead.find(id).await?;
        let (request, read) = match &job {
            Some(job) => (
                on_dead_job(DELETE_DEAD_JOB, job),
                Some(on_dead_job(GET_DEAD_JOB, job)),
            ),
            None => (DELETE_DEAD_JOB.on(authorization::dead_job(id)), None),
        };
        self.authorizer
            .authorize_or_hide_unless_readable(
                actor,
                &request,
                read.as_ref(),
                JobsError::NotFound.into(),
            )
            .await?;
        if job.is_none() {
            return Err(JobsError::NotFound.into());
        }
        self.dead.delete(id).await
    }
}

#[cfg(test)]
mod tests {
    use kernel::testing::FakeAuthorizer;

    use super::*;
    use crate::testing::{Jobs, at, kill};

    #[tokio::test]
    async fn forgets_the_dead_job_without_running_it() {
        let jobs = Jobs::new();
        let id = kill(&jobs, at(0)).await;
        let delete = jobs.at(at(1)).delete_dead_job;
        let admin = Actor::user(Uuid::now_v7());

        delete.execute(&admin, id).await.unwrap();

        assert!(jobs.dead_jobs().await.is_empty());
        assert!(
            jobs.at(at(1))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
        let again = delete.execute(&admin, id).await.unwrap_err();
        assert_eq!(again.code(), "jobs.not_found");
    }

    #[tokio::test]
    async fn callers_who_may_not_delete_it_leave_it_dead() {
        let jobs = Jobs::with(FakeAuthorizer::allowing(|_, request| {
            request.action().name() == "jobs:GetDeadJob"
        }));
        let id = kill(&jobs, at(0)).await;

        let err = jobs
            .at(at(1))
            .delete_dead_job
            .execute(&Actor::user(Uuid::now_v7()), id)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(jobs.dead_jobs().await.len(), 1);
    }
}
