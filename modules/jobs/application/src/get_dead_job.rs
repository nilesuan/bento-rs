use std::sync::Arc;

use jobs_domain::{
    DeadJobRepository, JobId, JobsError,
    authorization::{self, GET_DEAD_JOB, on_dead_job},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::DeadJobView;

/// Fetches one dead job: what it carried and why it died. Needs
/// `jobs:GetDeadJob` on `urn:bento::jobs:dead-job/<id>`, with its `jobs:Kind`. A dead
/// job the caller may not read is `jobs.not_found`, like one that does not
/// exist.
#[derive(Clone)]
pub struct GetDeadJob {
    authorizer: Arc<dyn Authorizer>,
    dead: Arc<dyn DeadJobRepository>,
}

impl GetDeadJob {
    pub fn new(authorizer: Arc<dyn Authorizer>, dead: Arc<dyn DeadJobRepository>) -> Self {
        Self { authorizer, dead }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<DeadJobView, AppError> {
        let id = JobId::from_uuid(id);
        // Policies test the job's kind, so it is loaded first; nothing about
        // it leaves this function unless the caller may read it.
        let job = self.dead.find(id).await?;
        let request = match &job {
            Some(job) => on_dead_job(GET_DEAD_JOB, job),
            None => GET_DEAD_JOB.on(authorization::dead_job(id)),
        };
        self.authorizer
            .authorize_or_hide(actor, &request, JobsError::NotFound.into())
            .await?;
        let job = job.ok_or(JobsError::NotFound)?;
        Ok(DeadJobView::from(&job))
    }
}

#[cfg(test)]
mod tests {
    use jobs_domain::authorization::KIND;
    use kernel::testing::FakeAuthorizer;

    use super::*;
    use crate::testing::{Jobs, at, kill};

    #[tokio::test]
    async fn asks_about_the_dead_job_with_its_kind() {
        let jobs = Jobs::new();
        let id = kill(&jobs, at(0)).await;

        let found = jobs
            .at(at(1))
            .get_dead_job
            .execute(&Actor::user(Uuid::now_v7()), id)
            .await
            .unwrap();

        assert_eq!(found.id, id);
        let asked = jobs.authorizer.asked();
        assert_eq!(
            asked[0].resource(),
            format!("urn:bento::jobs:dead-job/{id}")
        );
        assert_eq!(
            asked[0].values(KIND),
            Some(&["files:DeleteContent".to_owned()][..])
        );
    }

    #[tokio::test]
    async fn a_dead_job_the_caller_may_not_read_is_not_found() {
        let jobs = Jobs::with(FakeAuthorizer::deny_all());
        let id = kill(&jobs, at(0)).await;
        let get = jobs.at(at(1)).get_dead_job;
        let someone = Actor::user(Uuid::now_v7());

        let hidden = get.execute(&someone, id).await.unwrap_err();
        let missing = get.execute(&someone, Uuid::now_v7()).await.unwrap_err();

        assert_eq!(hidden.code(), "jobs.not_found");
        assert_eq!(missing.code(), "jobs.not_found");
    }
}
