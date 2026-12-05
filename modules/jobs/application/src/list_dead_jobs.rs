use std::sync::Arc;

use jobs_domain::{
    DeadJob, DeadJobRepository,
    authorization::{ALL_DEAD_JOBS, KIND, LIST_DEAD_JOBS},
};
use kernel::{Actor, AppError, Authorizer, Page, PageRequest};

use crate::DeadJobView;

/// Lists dead jobs, newest first: all of them, or those of one kind. Needs
/// `jobs:ListDeadJobs` on `urn:bento::jobs:dead-job/*`, with `jobs:Kind` when only
/// one kind is asked for, so that a policy can cover one module's jobs.
/// A page of every kind is asked about again with each kind it holds: a
/// policy that denies one kind denies the page, and the caller asks for
/// the kinds it may see one at a time.
#[derive(Clone)]
pub struct ListDeadJobs {
    authorizer: Arc<dyn Authorizer>,
    dead: Arc<dyn DeadJobRepository>,
}

impl ListDeadJobs {
    pub fn new(authorizer: Arc<dyn Authorizer>, dead: Arc<dyn DeadJobRepository>) -> Self {
        Self { authorizer, dead }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        kind: Option<&str>,
        page: PageRequest,
    ) -> Result<Page<DeadJobView>, AppError> {
        let mut request = LIST_DEAD_JOBS.on(ALL_DEAD_JOBS);
        if let Some(kind) = kind {
            request = request.with(KIND, kind);
        }
        self.authorizer.authorize(actor, &request).await?;
        let page = self.dead.list(kind, page).await?;
        if kind.is_none() {
            let mut kinds: Vec<&str> = page.items().iter().map(DeadJob::kind).collect();
            kinds.sort_unstable();
            kinds.dedup();
            for kind in kinds {
                self.authorizer
                    .authorize(actor, &LIST_DEAD_JOBS.on(ALL_DEAD_JOBS).with(KIND, kind))
                    .await?;
            }
        }
        Ok(page.map(|job| DeadJobView::from(&job)))
    }
}

#[cfg(test)]
mod tests {
    use kernel::testing::FakeAuthorizer;
    use uuid::Uuid;

    use super::*;
    use crate::testing::{Jobs, at, kill};

    #[tokio::test]
    async fn asks_about_every_dead_job_or_about_one_kind() {
        let jobs = Jobs::new();
        kill(&jobs, at(0)).await;
        let admin = Actor::user(Uuid::now_v7());
        let list = jobs.at(at(1)).list_dead_jobs;

        let all = list
            .execute(&admin, None, PageRequest::default())
            .await
            .unwrap();
        let some = list
            .execute(&admin, Some("orders:SendReceipt"), PageRequest::default())
            .await
            .unwrap();

        assert_eq!(all.items().len(), 1);
        assert!(some.items().is_empty());
        let asked = jobs.authorizer.asked();
        assert_eq!(asked[0].resource(), "urn:bento::jobs:dead-job/*");
        assert_eq!(asked[0].values(KIND), None);
        assert_eq!(
            asked[1].values(KIND),
            Some(&["files:DeleteContent".to_owned()][..]),
            "the kind on the page"
        );
        assert_eq!(
            asked[2].values(KIND),
            Some(&["orders:SendReceipt".to_owned()][..])
        );
        assert_eq!(asked.len(), 3);
    }

    #[tokio::test]
    async fn a_kind_the_caller_may_not_see_denies_a_page_of_every_kind() {
        let jobs = Jobs::with(FakeAuthorizer::allowing(|_, request| {
            request.values(KIND) != Some(&["files:DeleteContent".to_owned()][..])
        }));
        kill(&jobs, at(0)).await;
        let support = Actor::user(Uuid::now_v7());
        let list = jobs.at(at(1)).list_dead_jobs;

        let err = list
            .execute(&support, None, PageRequest::default())
            .await
            .unwrap_err();
        let theirs = list
            .execute(&support, Some("orders:SendReceipt"), PageRequest::default())
            .await
            .unwrap();

        assert_eq!(err.code(), "authorization.denied");
        assert!(theirs.items().is_empty());
    }

    #[tokio::test]
    async fn callers_who_may_not_list_dead_jobs_are_refused() {
        let jobs = Jobs::with(FakeAuthorizer::deny_all());
        let list = jobs.at(at(0)).list_dead_jobs;

        let signed_in = list
            .execute(&Actor::user(Uuid::now_v7()), None, PageRequest::default())
            .await
            .unwrap_err();
        let anonymous = list
            .execute(&Actor::anonymous(), None, PageRequest::default())
            .await
            .unwrap_err();

        assert_eq!(signed_in.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
