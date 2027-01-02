use std::sync::Arc;

use jobs_domain::{
    DeadJob, DeadJobRepository,
    authorization::{ALL_DEAD_JOBS, GET_DEAD_JOB, KIND, LIST_DEAD_JOBS},
};
use kernel::{AccessRequest, Actor, AppError, Authorizer, Page, PageRequest};

use crate::DeadJobView;

/// Lists dead jobs, newest first: all of them, or those of one kind. Needs
/// `jobs:ListDeadJobs` on `urn:bento::jobs:dead-job/*`, with `jobs:Kind` when only
/// one kind is asked for, so that a policy can cover one module's jobs.
/// Then, since the page shows each job's payload and error, as reading it
/// does, it asks `jobs:ListDeadJobs` and `jobs:GetDeadJob` on the same with
/// each kind on the page, and refuses the whole page if one is refused: a
/// policy that denies one kind denies every page that holds it, and the
/// caller asks for the kinds it may see one at a time (ADR 0071).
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
        let permissions = self.authorizer.authorize_first(actor, &request).await?;
        let page = self.dead.list(kind, page).await?;
        let mut kinds: Vec<&str> = page.items().iter().map(DeadJob::kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        let each: Vec<AccessRequest> = kinds
            .into_iter()
            .flat_map(|kind| {
                [LIST_DEAD_JOBS, GET_DEAD_JOB]
                    .map(|action| action.on(ALL_DEAD_JOBS).with(KIND, kind))
            })
            .collect();
        permissions.authorize_each(&each).await?;
        Ok(page.map(|job| DeadJobView::from(&job)))
    }
}

#[cfg(test)]
mod tests {
    use kernel::testing::{FakeAuthorizer, unreadable_page};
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
        assert_eq!(
            jobs.authorizer.reads(),
            2,
            "one of the caller's policies for each list"
        );
        let on_kind =
            |action: kernel::Action, kind: &str| action.on(ALL_DEAD_JOBS).with(KIND, kind);
        assert_eq!(
            jobs.authorizer.asked(),
            [
                LIST_DEAD_JOBS.on(ALL_DEAD_JOBS),
                on_kind(LIST_DEAD_JOBS, "files:DeleteContent"),
                on_kind(GET_DEAD_JOB, "files:DeleteContent"),
                on_kind(LIST_DEAD_JOBS, "orders:SendReceipt"),
            ],
            "the list, then the kind on its page; an empty page asks no more"
        );
    }

    #[tokio::test]
    async fn listing_dead_jobs_needs_the_right_to_read_them() {
        let jobs = Jobs::with(FakeAuthorizer::allowing(|_, request| {
            request.action() == LIST_DEAD_JOBS
        }));
        kill(&jobs, at(0)).await;
        let triage = Actor::user(Uuid::now_v7());
        let list = jobs.at(at(1)).list_dead_jobs;

        for kind in [None, Some("files:DeleteContent")] {
            let err = list
                .execute(&triage, kind, PageRequest::default())
                .await
                .unwrap_err();
            assert_eq!(err.code(), "authorization.denied", "{kind:?}");
        }
        let none = list
            .execute(&triage, Some("orders:SendReceipt"), PageRequest::default())
            .await
            .unwrap();
        assert!(none.items().is_empty(), "an empty page shows nothing");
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
    async fn callers_who_may_not_list_dead_jobs_are_refused_before_a_page_is_read() {
        let jobs = Jobs::with(FakeAuthorizer::deny_all());
        let list = jobs.at(at(0)).list_dead_jobs;

        let signed_in = list
            .execute(&Actor::user(Uuid::now_v7()), None, unreadable_page())
            .await
            .unwrap_err();
        let anonymous = list
            .execute(&Actor::anonymous(), None, unreadable_page())
            .await
            .unwrap_err();

        assert_eq!(signed_in.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
