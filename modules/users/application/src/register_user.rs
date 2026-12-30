use std::{sync::Arc, time::Duration};

use kernel::{AppError, Clock, TimeDelta};
use users_domain::{Email, Erasures, User, UserError, UserId, UserName, UserRepository};
use uuid::Uuid;

use crate::{UserView, erase_user_data::settle};

/// Input of [`RegisterUser`]. Raw strings: validating them is the domain's job.
#[derive(Debug, Clone)]
pub struct RegisterUserInput {
    /// The id the caller chose, such as one derived from an identity
    /// provider's user, or `None` for a new one.
    pub id: Option<Uuid>,
    pub email: String,
    pub name: String,
}

/// Registers a user, refusing an email that is already taken.
///
/// Registering again under an id the caller chose returns the user who has
/// it, unchanged, so a caller can repeat the call, and two calls racing
/// under the same id get the same user.
///
/// An id the caller chose is refused with `users.erasure_pending` while the
/// erasure of a deleted user who had it has not finished, and for as long
/// after as a try of one of its passes that began before may still run: a
/// pass erases by that id, whatever account has it then (ADR 0094). Behind
/// an identity provider, that is the same identity enrolling again.
#[derive(Clone)]
pub struct RegisterUser {
    users: Arc<dyn UserRepository>,
    erasures: Arc<dyn Erasures>,
    clock: Arc<dyn Clock>,
    /// How long after an erasure has ended its id stays refused.
    settle: TimeDelta,
}

impl RegisterUser {
    /// `erasures` keeps the users' erasures. `longest_run` is the longest a
    /// request or a job may run before it is stopped, as
    /// [`EraseUserData`](crate::EraseUserData) gets it: an id stays refused
    /// that long, and a minute, after its erasure has ended, by the
    /// erasures' store's clock.
    pub fn new(
        users: Arc<dyn UserRepository>,
        erasures: Arc<dyn Erasures>,
        clock: Arc<dyn Clock>,
        longest_run: Duration,
    ) -> Self {
        Self {
            users,
            erasures,
            clock,
            settle: settle(longest_run),
        }
    }

    pub async fn execute(&self, input: RegisterUserInput) -> Result<UserView, AppError> {
        let id = input.id.map(UserId::from_uuid);
        // Before the address and the name are checked: they may be ones
        // that an earlier release took, and that this one refuses.
        if let Some(user) = self.registered(id).await? {
            return Ok(user);
        }
        let email = Email::parse(&input.email)?;
        let name = UserName::parse(&input.name)?;
        if let Some(id) = id
            && self.erasures.holds(id, self.settle).await?
        {
            return Err(UserError::ErasurePending.into());
        }
        if let Some(holder) = self.users.find_by_email(&email).await? {
            // A call racing this one under the same id may have registered
            // between the two lookups.
            if id.is_some_and(|id| holder.id() == id) {
                return Ok(UserView::from(&holder));
            }
            return Err(UserError::EmailTaken.into());
        }

        let now = self.clock.now();
        let user = match id {
            Some(id) => User::register_with_id(id, email, name, now),
            None => User::register(email, name, now),
        };
        // The repository also enforces unique emails and ids, which covers
        // two registrations racing past the checks above. Under one id, the
        // one that lost returns what the other registered.
        match self.users.insert(&user).await {
            Ok(()) => Ok(UserView::from(&user)),
            Err(err) => self.registered(id).await?.ok_or(err),
        }
    }

    /// The user who has `id`, if it is given and taken.
    async fn registered(&self, id: Option<UserId>) -> Result<Option<UserView>, AppError> {
        let Some(id) = id else {
            return Ok(None);
        };
        Ok(self
            .users
            .find_by_id(id)
            .await?
            .as_ref()
            .map(UserView::from))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use kernel::{
        Change, ErrorKind, FixedClock, Page, PageRequest, SystemClock, TimeDelta, Timestamp,
    };
    use users_domain::{Corrected, Correction, LastPass, StoredAddress};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::testing::ManualClock;

    /// The longest a request or a job may run, in these tests: an id stays
    /// refused for two minutes after its erasure has ended.
    const LONGEST_RUN: Duration = Duration::from_secs(60);

    fn register_user() -> RegisterUser {
        let users = Arc::new(InMemoryUserRepository::default());
        let now = Timestamp::from_timestamp(1_767_225_600, 0).unwrap();
        RegisterUser::new(users.clone(), users, Arc::new(FixedClock(now)), LONGEST_RUN)
    }

    fn input(email: &str) -> RegisterUserInput {
        RegisterUserInput {
            id: None,
            email: email.to_owned(),
            name: "Ada Lovelace".to_owned(),
        }
    }

    #[tokio::test]
    async fn registers_a_user_with_a_normalised_email() {
        let user = register_user()
            .execute(input("Ada@Example.com"))
            .await
            .unwrap();

        assert_eq!(user.email.as_str(), "ada@example.com");
        assert_eq!(user.name, "Ada Lovelace");
        assert_eq!(user.created_at.timestamp(), 1_767_225_600);
    }

    #[tokio::test]
    async fn refuses_an_email_that_is_already_taken() {
        let register = register_user();
        register.execute(input("ada@example.com")).await.unwrap();

        let err = register
            .execute(input("ADA@example.com"))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert_eq!(err.code(), "users.email_taken");
    }

    fn input_with_id(id: Uuid, email: &str) -> RegisterUserInput {
        RegisterUserInput {
            id: Some(id),
            ..input(email)
        }
    }

    #[tokio::test]
    async fn registers_a_user_under_the_id_given() {
        let id = Uuid::now_v7();

        let user = register_user()
            .execute(input_with_id(id, "ada@example.com"))
            .await
            .unwrap();

        assert_eq!(user.id, id);
    }

    #[tokio::test]
    async fn registering_again_under_the_same_id_returns_the_same_user() {
        let register = register_user();
        let id = Uuid::now_v7();
        let first = register
            .execute(input_with_id(id, "ada@example.com"))
            .await
            .unwrap();

        let again = register
            .execute(RegisterUserInput {
                name: "Ada King".to_owned(),
                ..input_with_id(id, "ada.king@example.com")
            })
            .await
            .unwrap();

        assert_eq!(again, first, "unchanged");
    }

    #[tokio::test]
    async fn a_user_whose_address_is_no_longer_accepted_is_returned_under_their_id() {
        // As an earlier release registered them, with a zero-width joiner.
        let address = "ada\u{200d}@example.com";
        let users = Arc::new(InMemoryUserRepository::default());
        let now = Timestamp::from_timestamp(1_767_225_600, 0).unwrap();
        let ada = User::register_with_id(
            UserId::generate(),
            Email::from_stored(address).unwrap(),
            UserName::parse("Ada Lovelace").unwrap(),
            now,
        );
        users.insert(&ada).await.unwrap();

        let again = RegisterUser::new(users.clone(), users, Arc::new(FixedClock(now)), LONGEST_RUN)
            .execute(input_with_id(ada.id().as_uuid(), address))
            .await
            .unwrap();

        assert_eq!(again, UserView::from(&ada), "unchanged");
    }

    #[tokio::test]
    async fn an_id_does_not_take_the_email_of_another_user() {
        let register = register_user();
        register.execute(input("ada@example.com")).await.unwrap();

        let err = register
            .execute(input_with_id(Uuid::now_v7(), "ada@example.com"))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "users.email_taken");
    }

    /// Lets one registration through, as another one racing it would see
    /// the store: empty, until it inserts, or, with `before_email_lookup`,
    /// until it looks the email up.
    struct Racing {
        inner: InMemoryUserRepository,
        winner: Mutex<Option<User>>,
        before_email_lookup: bool,
    }

    impl Racing {
        async fn let_the_winner_in(&self) -> Result<(), AppError> {
            let winner = self.winner.lock().unwrap().take();
            if let Some(winner) = winner {
                self.inner.insert(&winner).await?;
            }
            Ok(())
        }
    }

    #[async_trait]
    impl UserRepository for Racing {
        async fn insert(&self, user: &User) -> Result<(), AppError> {
            self.let_the_winner_in().await?;
            self.inner.insert(user).await
        }

        async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError> {
            self.inner.find_by_id(id).await
        }

        async fn address_of(&self, id: UserId) -> Result<Option<StoredAddress>, AppError> {
            self.inner.address_of(id).await
        }

        async fn among(&self, ids: &[UserId]) -> Result<Vec<UserId>, AppError> {
            self.inner.among(ids).await
        }

        async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError> {
            if self.before_email_lookup {
                self.let_the_winner_in().await?;
            }
            self.inner.find_by_email(email).await
        }

        async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError> {
            UserRepository::list(&self.inner, page).await
        }

        async fn delete(&self, id: UserId, change: &Change) -> Result<bool, AppError> {
            self.inner.delete(id, change).await
        }

        async fn correct(
            &self,
            id: UserId,
            correction: &Correction,
            change: &Change,
        ) -> Result<Option<Corrected>, AppError> {
            self.inner.correct(id, correction, change).await
        }
    }

    #[tokio::test]
    async fn two_registrations_racing_under_one_id_get_the_same_user() {
        for before_email_lookup in [false, true] {
            let id = Uuid::now_v7();
            let now = Timestamp::from_timestamp(1_767_225_600, 0).unwrap();
            let winner = User::register_with_id(
                UserId::from_uuid(id),
                Email::parse("ada@example.com").unwrap(),
                UserName::parse("Ada Lovelace").unwrap(),
                now,
            );
            let register = RegisterUser::new(
                Arc::new(Racing {
                    inner: InMemoryUserRepository::default(),
                    winner: Mutex::new(Some(winner.clone())),
                    before_email_lookup,
                }),
                Arc::new(InMemoryUserRepository::default()),
                Arc::new(FixedClock(now)),
                LONGEST_RUN,
            );

            let user = register
                .execute(input_with_id(id, "ada@example.com"))
                .await
                .unwrap();

            assert_eq!(
                user,
                UserView::from(&winner),
                "the winner registered before the email lookup: {before_email_lookup}"
            );
        }
    }

    #[tokio::test]
    async fn an_id_is_refused_while_the_erasure_of_a_user_who_had_it_has_not_finished() {
        let clock = Arc::new(ManualClock::at(SystemClock.now()));
        let users = Arc::new(InMemoryUserRepository::with_clock(clock.clone()));
        let register = RegisterUser::new(users.clone(), users.clone(), clock.clone(), LONGEST_RUN);
        let (erased, other) = (Uuid::now_v7(), Uuid::now_v7());
        let erasure = users
            .begin_erasure(UserId::from_uuid(erased), Uuid::now_v7(), clock.now(), None)
            .await
            .unwrap();

        let err = register
            .execute(input_with_id(erased, "ada@example.com"))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert_eq!(err.code(), "users.erasure_pending");
        assert_eq!(
            users.find_by_id(UserId::from_uuid(erased)).await.unwrap(),
            None,
            "no account is made"
        );
        assert!(
            users
                .find_by_email(&Email::parse("ada@example.com").unwrap())
                .await
                .unwrap()
                .is_none()
        );
        let new = register
            .execute(input_with_id(other, "ada@example.com"))
            .await
            .expect("another id is free");
        assert_eq!(new.id, other);
        let pass = Uuid::now_v7();
        assert!(
            users
                .set_latest_pass(UserId::from_uuid(erased), erasure, pass, true)
                .await
                .unwrap()
        );
        assert!(
            users
                .end_erasure(UserId::from_uuid(erased), LastPass::Named(pass))
                .await
                .unwrap()
        );

        // A try of a pass that read the record before the erasure ended
        // may still erase by the id for as long as a try may run, and a
        // minute.
        for wait in [
            TimeDelta::zero(),
            TimeDelta::minutes(2) - TimeDelta::microseconds(1),
        ] {
            clock.advance(wait);
            let err = register
                .execute(input_with_id(erased, "ada.back@example.com"))
                .await
                .unwrap_err();
            assert_eq!(err.code(), "users.erasure_pending", "{wait} after it ended");
        }
        clock.advance(TimeDelta::microseconds(1));
        let back = register
            .execute(input_with_id(erased, "ada.back@example.com"))
            .await
            .expect("two minutes after the erasure has finished");
        assert_eq!(back.id, erased);
    }

    #[tokio::test]
    async fn rejects_an_invalid_email() {
        // The second has a zero-width space, and looks like Ada's.
        for email in ["not-an-email", "ada\u{200b}@example.com"] {
            let err = register_user().execute(input(email)).await.unwrap_err();

            assert_eq!(err.kind(), ErrorKind::Validation, "{email:?}");
            assert_eq!(err.code(), "users.invalid_email", "{email:?}");
        }
    }
}
