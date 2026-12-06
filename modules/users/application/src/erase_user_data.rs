use std::{fmt, sync::Arc};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::{AppError, ErasedUser, Job, JobHandler, UserEraser};
use serde::{Deserialize, Serialize};
use users_domain::{UserId, UserRepository};
use uuid::Uuid;

/// What a `users:EraseUserData` job carries: who to erase, as their account
/// named them. The address is personal data: it waits in the queue only
/// until the job is done, or with the dead job until an admin retries or
/// deletes it, and it is never logged.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UserToErase {
    pub user_id: Uuid,
    pub email: String,
    pub deleted_at: DateTime<Utc>,
}

/// The modules' erasers, in the order they run, each with its module's
/// name, which errors and logs give.
pub type UserErasers = Vec<(&'static str, Arc<dyn UserEraser>)>;

/// Runs `users:EraseUserData` jobs, which [`DeleteUser`](crate::DeleteUser)
/// queues: deletes the account, if it is still there, then asks every
/// module's [`UserEraser`] to erase what it holds about the user, in the
/// order `server` gives them. Identity comes first, so that the user's
/// tokens stop before the rest is erased, and nothing they do afterwards
/// is left behind.
///
/// Every eraser runs, even after one fails, so that a module that does not
/// answer holds up no other. Then, if any failed, the try fails with an
/// internal error that names them, and the next try runs every eraser
/// again: each is idempotent, so what was erased stays erased.
pub struct EraseUserData {
    users: Arc<dyn UserRepository>,
    erasers: UserErasers,
}

impl EraseUserData {
    pub fn new(users: Arc<dyn UserRepository>, erasers: UserErasers) -> Self {
        Self { users, erasers }
    }
}

/// The modules whose erasers failed, as a try's error gives them: their
/// names only, since their errors may quote what they hold.
struct Unerased(Vec<&'static str>);

impl fmt::Display for Unerased {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "could not erase the user's data in {}; the next try erases it",
            self.0.join(", ")
        )
    }
}

#[async_trait]
impl JobHandler for EraseUserData {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let erase: UserToErase = job.payload()?;
        let user = ErasedUser {
            id: erase.user_id,
            email: erase.email,
            deleted_at: erase.deleted_at,
        };
        // Deleted already, unless the use case failed after queuing this.
        self.users.delete(UserId::from_uuid(user.id)).await?;

        let mut failed = Vec::new();
        for (module, eraser) in &self.erasers {
            if let Err(err) = eraser.erase_user(&user).await {
                tracing::warn!(
                    user.id = %user.id,
                    module,
                    error = ?err,
                    "could not erase a deleted user's data in a module; the job tries again"
                );
                failed.push(*module);
            }
        }
        if !failed.is_empty() {
            return Err(AppError::internal(Unerased(failed).to_string()));
        }
        tracing::info!(user.id = %user.id, "a deleted user's data is erased in every module");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use kernel::{ErrorKind, SystemClock, testing::FakeUserEraser};
    use users_domain::jobs::ERASE_USER_DATA;
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{RegisterUser, RegisterUserInput};

    fn job(payload: &str) -> Job {
        Job::new(
            Uuid::now_v7(),
            ERASE_USER_DATA,
            payload,
            1,
            DateTime::UNIX_EPOCH,
        )
    }

    fn payload(id: Uuid) -> String {
        format!(
            r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"2026-01-01T00:00:00Z"}}"#
        )
    }

    async fn registered(users: &Arc<InMemoryUserRepository>) -> Uuid {
        RegisterUser::new(users.clone(), Arc::new(SystemClock))
            .execute(RegisterUserInput {
                id: None,
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn asks_every_module_in_order_and_does_no_harm_when_it_runs_again() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let (identity, orders) = (
            Arc::new(FakeUserEraser::new()),
            Arc::new(FakeUserEraser::new()),
        );
        let handler = EraseUserData::new(
            users.clone(),
            vec![("identity", identity.clone()), ("orders", orders.clone())],
        );
        let run = job(&payload(ada));

        handler.handle(&run).await.unwrap();
        handler.handle(&run).await.unwrap();

        let expected = ErasedUser {
            id: ada,
            email: "ada@example.com".to_owned(),
            deleted_at: "2026-01-01T00:00:00Z".parse().unwrap(),
        };
        assert_eq!(identity.erased(), [expected.clone(), expected.clone()]);
        assert_eq!(orders.erased(), [expected.clone(), expected]);
        assert_eq!(
            users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
            None,
            "the account goes too, if the use case left it"
        );
    }

    #[tokio::test]
    async fn a_module_that_fails_holds_up_no_other_and_the_job_is_tried_again() {
        let users = Arc::new(InMemoryUserRepository::default());
        let (files, notifications) = (
            Arc::new(FakeUserEraser::down()),
            Arc::new(FakeUserEraser::new()),
        );
        let handler = EraseUserData::new(
            users,
            vec![
                ("files", files.clone()),
                ("notifications", notifications.clone()),
            ],
        );

        let err = handler
            .handle(&job(&payload(Uuid::now_v7())))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(files.erased().len(), 1);
        assert_eq!(notifications.erased().len(), 1, "erased all the same");
        let message = Unerased(vec!["files"]).to_string();
        assert!(message.contains("files"), "{message}");
        assert!(!message.contains("ada@example.com"), "{message}");
    }

    #[tokio::test]
    async fn a_payload_without_a_user_can_never_succeed() {
        let eraser = Arc::new(FakeUserEraser::new());
        let handler = EraseUserData::new(
            Arc::new(InMemoryUserRepository::default()),
            vec![("orders", eraser.clone())],
        );

        let err = handler.handle(&job("{}")).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Validation, "never tried again");
        assert_eq!(err.code(), "job.invalid_payload");
        assert!(eraser.erased().is_empty());
    }
}
