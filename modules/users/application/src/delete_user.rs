use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer, Clock, Jobs, NewJob};
use users_domain::{
    UserError, UserId, UserRepository,
    authorization::{self, DELETE_USER, GET_USER},
    jobs::ERASE_USER_DATA,
};
use uuid::Uuid;

use crate::erase_user_data::UserToErase;

/// Deletes a user, and erases what every module holds about them. Needs
/// `users:DeleteUser` on `urn:bento::users:user/<id>`, which only
/// `AdministratorAccess` allows by default: not even users themselves may,
/// so that a stolen access token cannot erase an account.
///
/// Someone who may read the user but not delete them, such as the user
/// themselves or support staff, is told so (403); to anyone else the user
/// does not exist (404).
///
/// The account goes at once: the user can no longer sign in, and is no
/// longer found. The rest of their data, in every module, is erased by a
/// `users:EraseUserData` job ([`EraseUserData`](crate::EraseUserData)),
/// which is queued first, so that a failure leaves either nothing done or
/// a job that finishes the work. The job is tried again while a module
/// does not answer, and waits for an admin if it dies (ADR 0042).
#[derive(Clone)]
pub struct DeleteUser {
    authorizer: Arc<dyn Authorizer>,
    users: Arc<dyn UserRepository>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl DeleteUser {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        users: Arc<dyn UserRepository>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            users,
            jobs,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<(), AppError> {
        let resource = authorization::user(id);
        self.authorizer
            .authorize_or_hide_unless_readable(
                actor,
                &DELETE_USER.on(resource.clone()),
                Some(&GET_USER.on(resource)),
                UserError::NotFound.into(),
            )
            .await?;
        // Sample before the lookup: even a concurrent deletion after the read
        // cannot move this legacy email cutoff into the next account.
        let deleted_at = self.clock.now();
        let user = self
            .users
            .find_by_id(UserId::from_uuid(id))
            .await?
            .ok_or(UserError::NotFound)?;

        // The job first: if queuing it fails, nothing has changed, and the
        // admin can try again. Once it is queued, it finishes the erasure
        // even if deleting the account here fails.
        let erase = UserToErase {
            user_id: id,
            email: user.email().as_str().to_owned(),
            deleted_at,
        };
        self.jobs
            .enqueue(NewJob::new(ERASE_USER_DATA, &erase)?)
            .await?;
        self.users.delete(user.id()).await?;
        // By id only: who was deleted, and by whom.
        tracing::info!(
            user.id = %id,
            by = ?actor.principal_id(),
            "user deleted; their data is being erased"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        ErrorKind, FixedClock, SystemClock,
        testing::{FakeAuthorizer, FakeJobs},
    };
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{RegisterUser, RegisterUserInput};

    struct Setup {
        users: Arc<InMemoryUserRepository>,
        jobs: Arc<FakeJobs>,
        authorizer: Arc<FakeAuthorizer>,
        ada: Uuid,
    }

    impl Setup {
        async fn new(authorizer: FakeAuthorizer, jobs: FakeJobs) -> Self {
            let users = Arc::new(InMemoryUserRepository::default());
            let ada = RegisterUser::new(users.clone(), Arc::new(SystemClock))
                .execute(RegisterUserInput {
                    id: None,
                    email: "Ada@Example.com".to_owned(),
                    name: "Ada".to_owned(),
                })
                .await
                .unwrap()
                .id;
            Self {
                users,
                jobs: Arc::new(jobs),
                authorizer: Arc::new(authorizer),
                ada,
            }
        }

        fn delete_user(&self) -> DeleteUser {
            DeleteUser::new(
                self.authorizer.clone(),
                self.users.clone(),
                self.jobs.clone(),
                Arc::new(FixedClock("2026-01-01T00:00:00Z".parse().unwrap())),
            )
        }

        async fn exists(&self, id: Uuid) -> bool {
            self.users
                .find_by_id(UserId::from_uuid(id))
                .await
                .unwrap()
                .is_some()
        }
    }

    #[tokio::test]
    async fn deletes_the_account_and_queues_the_erasure_of_the_rest() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;
        let admin = Actor::user(Uuid::now_v7());

        setup
            .delete_user()
            .execute(&admin, setup.ada)
            .await
            .unwrap();

        assert!(!setup.exists(setup.ada).await);
        let queued = setup.jobs.enqueued();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind(), ERASE_USER_DATA);
        assert_eq!(
            queued[0].payload(),
            format!(
                r#"{{"userId":"{}","email":"ada@example.com","deletedAt":"2026-01-01T00:00:00Z"}}"#,
                setup.ada
            ),
            "the address as the account kept it, and when it went: the outbox finds emails by them"
        );
    }

    #[tokio::test]
    async fn asks_to_delete_the_user() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;

        setup
            .delete_user()
            .execute(&Actor::user(Uuid::now_v7()), setup.ada)
            .await
            .unwrap();

        assert_eq!(
            setup.authorizer.asked(),
            [DELETE_USER.on(format!("urn:bento::users:user/{}", setup.ada))]
        );
    }

    #[tokio::test]
    async fn callers_who_may_read_the_user_are_told_they_may_not_delete_them() {
        let setup = Setup::new(
            FakeAuthorizer::allowing(|_, request| request.action() == GET_USER),
            FakeJobs::new(),
        )
        .await;

        let herself = setup
            .delete_user()
            .execute(&Actor::user(setup.ada), setup.ada)
            .await
            .unwrap_err();

        assert_eq!(herself.code(), "authorization.denied");
        assert_eq!(herself.kind(), ErrorKind::Forbidden);
        assert!(setup.exists(setup.ada).await);
        assert!(setup.jobs.enqueued().is_empty());
    }

    #[tokio::test]
    async fn to_everyone_else_the_user_does_not_exist() {
        let denied = Setup::new(FakeAuthorizer::deny_all(), FakeJobs::new()).await;
        let allowed = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;

        let stranger = denied
            .delete_user()
            .execute(&Actor::user(Uuid::now_v7()), denied.ada)
            .await
            .unwrap_err();
        let anonymous = denied
            .delete_user()
            .execute(&Actor::anonymous(), denied.ada)
            .await
            .unwrap_err();
        let missing = allowed
            .delete_user()
            .execute(&Actor::user(Uuid::now_v7()), Uuid::now_v7())
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "users.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
        assert_eq!(missing.code(), "users.not_found");
        assert!(denied.exists(denied.ada).await);
        assert!(denied.jobs.enqueued().is_empty());
        assert!(allowed.jobs.enqueued().is_empty());
    }

    #[tokio::test]
    async fn nothing_changes_when_the_erasure_cannot_be_queued() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::down()).await;

        let err = setup
            .delete_user()
            .execute(&Actor::user(Uuid::now_v7()), setup.ada)
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(
            setup.exists(setup.ada).await,
            "the account stays, so that deleting it again erases everything"
        );
    }
}
