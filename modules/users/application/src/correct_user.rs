use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer, Change, Clock};
use users_domain::{
    Corrected, Correction, Email, OfServiceAccount, ServiceAccounts, SessionsNotEnded, UserError,
    UserId, UserName, UserRepository, UserSessions,
    authorization::{self, CORRECT_USER},
};
use uuid::Uuid;

/// Input of [`CorrectUser`]: what to put in the place of the user's own. Raw
/// strings, as in [`RegisterUserInput`](crate::RegisterUserInput).
#[derive(Debug, Clone)]
pub enum CorrectUserInput {
    Email(String),
    Name(String),
}

impl CorrectUserInput {
    fn parse(&self) -> Result<Correction, UserError> {
        match self {
            Self::Email(email) => Email::parse(email).map(Correction::Email),
            Self::Name(name) => UserName::parse(name).map(Correction::Name),
        }
    }
}

/// Gives a user another address or another name, such as one who mistyped
/// theirs and so gets no email. Needs `users:CorrectUser` on
/// `urn:bento::users:user/<id>`. No API offers it: an operator does it, with
/// the `users correct` command.
///
/// It is checked as at sign-up, and an address that another user has is
/// refused with `users.email_taken`. Whoever reads the address that a user
/// had may be signed in as them, or hold a link that sets their password. So
/// with another address, every session of theirs ends, and so does every
/// link in an email that they got ([`UserSessions`], ADR 0186). Another name
/// ends nothing. Their roles stay, and so do their password and whether their
/// address is confirmed. So whoever corrects an address answers for it. The id
/// says nothing of whose the account is: whoever can read the database knows
/// them all.
///
/// The address is saved first, so that no link is made for the old one once
/// they have ended. Where they cannot be ended, it stays, and the answer is an
/// internal error whose cause says so. Correcting it again, to the same one,
/// ends them.
///
/// The id of a service account is refused with `users.id_of_service_account`:
/// a user stored under it was written by somebody else, and with an address of
/// theirs they would sign in with what the program may do
/// ([`ServiceAccounts`]). Where only a record or a row that does not count
/// says that a service account has it, or had it, the answer is
/// `users.said_to_be_service_account`: somebody may have deleted or changed
/// the program's account, and may as well have added that about a person. So
/// whoever has made sure that the id is a person's, such as by a backup, says
/// so, and goes on.
///
/// It is recorded, in the same transaction, that the user was corrected, when
/// and by whom (ADR 0049), and neither what they had nor what they have now.
#[derive(Clone)]
pub struct CorrectUser {
    authorizer: Arc<dyn Authorizer>,
    users: Arc<dyn UserRepository>,
    service_accounts: Arc<dyn ServiceAccounts>,
    sessions: Arc<dyn UserSessions>,
    clock: Arc<dyn Clock>,
}

impl CorrectUser {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        users: Arc<dyn UserRepository>,
        service_accounts: Arc<dyn ServiceAccounts>,
        sessions: Arc<dyn UserSessions>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            users,
            service_accounts,
            sessions,
            clock,
        }
    }

    /// Corrects the user, and returns what that left of them. `is_a_person`
    /// says that whoever asks has made sure that the id is no program's.
    pub async fn execute(
        &self,
        actor: &Actor,
        id: Uuid,
        input: &CorrectUserInput,
        is_a_person: bool,
    ) -> Result<Corrected, AppError> {
        let resource = authorization::user(id);
        self.authorizer
            .authorize_or_hide(
                actor,
                &CORRECT_USER.on(resource.clone()),
                UserError::NotFound.into(),
            )
            .await?;
        let correction = input.parse()?;
        let user = UserId::from_uuid(id);
        match self.service_accounts.with_id(user).await? {
            OfServiceAccount::Account => return Err(UserError::IdOfServiceAccount.into()),
            OfServiceAccount::BrokenRow | OfServiceAccount::Record if !is_a_person => {
                return Err(UserError::SaidToBeServiceAccount.into());
            }
            _ => {}
        }

        let change = Change::new(actor, CORRECT_USER, resource, self.clock.now()).principal(id);
        let corrected = self.users.correct(user, &correction, &change).await?;
        let corrected = corrected.ok_or(UserError::NotFound)?;
        change.trace();
        // By id only, and which of the two: what it is now is personal data.
        tracing::info!(
            user.id = %id,
            field = match correction {
                Correction::Email(_) => "email",
                Correction::Name(_) => "name",
            },
            by = ?actor.principal_id(),
            "user corrected"
        );
        if let Correction::Email(_) = correction {
            let ended = self.sessions.end_with_links(user).await;
            ended.map_err(|err| AppError::internal(SessionsNotEnded(err)))?;
        }
        Ok(corrected)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use kernel::{
        Author, ChangeFilter, ErrorKind, FixedClock, PageRequest, SystemClock, Timestamp,
        testing::{FakeAuthorizer, TracedChanges},
    };
    use users_domain::{ChangeLog, User};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::testing::{Programs, Sessions};

    struct Harness {
        correct_user: CorrectUser,
        authorizer: Arc<FakeAuthorizer>,
        users: Arc<InMemoryUserRepository>,
        programs: Arc<Programs>,
        sessions: Arc<Sessions>,
        ada: Uuid,
    }

    impl Harness {
        async fn new(authorizer: FakeAuthorizer) -> Self {
            let users = Arc::new(InMemoryUserRepository::default());
            let mut ids = Vec::new();
            for (email, name) in [("ada@exmaple.com", "Ada"), ("bob@example.com", "Bob")] {
                let user = User::register(
                    Email::parse(email).unwrap(),
                    UserName::parse(name).unwrap(),
                    SystemClock.now(),
                );
                users.insert(&user).await.unwrap();
                ids.push(user.id().as_uuid());
            }
            let authorizer = Arc::new(authorizer);
            let programs = Arc::new(Programs::default());
            let sessions = Arc::new(Sessions::default());
            Self {
                correct_user: CorrectUser::new(
                    authorizer.clone(),
                    users.clone(),
                    programs.clone(),
                    sessions.clone(),
                    Arc::new(FixedClock(Timestamp::UNIX_EPOCH)),
                ),
                authorizer,
                users,
                programs,
                sessions,
                ada: ids[0],
            }
        }

        /// The same users, whose sessions `sessions` ends.
        fn ending(self, sessions: Arc<dyn UserSessions>) -> Self {
            Self {
                correct_user: CorrectUser {
                    sessions,
                    ..self.correct_user.clone()
                },
                ..self
            }
        }

        async fn correct(&self, input: CorrectUserInput) -> Result<Corrected, AppError> {
            self.correct_user
                .execute(&Actor::system(), self.ada, &input, false)
                .await
        }

        /// As [`correct`](Self::correct), by an operator who has made sure
        /// that Ada is a person.
        async fn correct_a_person(&self, input: CorrectUserInput) -> Result<Corrected, AppError> {
            self.correct_user
                .execute(&Actor::system(), self.ada, &input, true)
                .await
        }

        /// Ada's address and name.
        async fn ada(&self) -> (String, String) {
            let ada = self.users.find_by_id(UserId::from_uuid(self.ada)).await;
            let ada = ada.unwrap().unwrap();
            (
                ada.email().as_str().to_owned(),
                ada.name().as_str().to_owned(),
            )
        }

        async fn records(&self) -> Vec<Change> {
            let page = PageRequest::default();
            let records = ChangeLog::list(&*self.users, &ChangeFilter::default(), page).await;
            records.unwrap().into_items()
        }
    }

    fn email(email: &str) -> CorrectUserInput {
        CorrectUserInput::Email(email.to_owned())
    }

    fn name(name: &str) -> CorrectUserInput {
        CorrectUserInput::Name(name.to_owned())
    }

    #[tokio::test]
    async fn an_address_and_a_name_are_put_right_as_at_sign_up() {
        let harness = Harness::new(FakeAuthorizer::allow_all()).await;

        harness.correct(email(" Ada@Example.com ")).await.unwrap();
        assert_eq!(
            harness.ada().await,
            ("ada@example.com".to_owned(), "Ada".to_owned())
        );
        harness.correct(name("Ada Lovelace")).await.unwrap();
        assert_eq!(
            harness.ada().await,
            ("ada@example.com".to_owned(), "Ada Lovelace".to_owned())
        );

        let asked = CORRECT_USER.on(format!("urn:bento::users:user/{}", harness.ada));
        assert_eq!(harness.authorizer.asked(), [asked.clone(), asked]);
    }

    /// Whoever reads the address that a user had may hold a session of theirs,
    /// or a link that sets their password.
    #[tokio::test]
    async fn another_address_ends_the_sessions_and_the_links_of_before_and_a_name_ends_none() {
        let harness = Harness::new(FakeAuthorizer::allow_all()).await;

        harness.correct(name("Ada Lovelace")).await.unwrap();
        assert!(harness.sessions.ended_with_links().is_empty());

        harness.correct(email("ada@example.com")).await.unwrap();
        assert_eq!(harness.sessions.ended_with_links(), [harness.ada]);
        assert!(harness.sessions.ended().is_empty(), "nobody is deleted");
    }

    /// What there is of sessions, asked to end some: which address the user
    /// has by then.
    struct ReadsTheAddress {
        users: Arc<InMemoryUserRepository>,
        found: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl UserSessions for ReadsTheAddress {
        async fn end_all(&self, _: UserId) -> Result<(), AppError> {
            unreachable!("nobody is deleted")
        }

        async fn end_with_links(&self, id: UserId) -> Result<(), AppError> {
            let user = self.users.find_by_id(id).await?.expect("the user");
            let address = user.email().as_str().to_owned();
            self.found.lock().unwrap().push(address);
            Ok(())
        }
    }

    /// A link that is made before then goes to the old address, and one made
    /// after then would not be ended.
    #[tokio::test]
    async fn the_new_address_is_saved_by_the_time_that_the_links_end() {
        let harness = Harness::new(FakeAuthorizer::allow_all()).await;
        let sessions = Arc::new(ReadsTheAddress {
            users: harness.users.clone(),
            found: Mutex::default(),
        });
        let harness = harness.ending(sessions.clone());

        harness.correct(email("ada@example.com")).await.unwrap();

        assert_eq!(*sessions.found.lock().unwrap(), ["ada@example.com"]);
    }

    #[tokio::test]
    async fn whoever_corrects_an_address_hears_when_the_sessions_go_on_and_can_do_it_again() {
        let harness = Harness::new(FakeAuthorizer::allow_all()).await;
        let sessions = harness.sessions.clone();
        let down = harness.ending(Arc::new(Sessions::down()));

        let failed = down.correct(email("ada@example.com")).await.unwrap_err();
        assert_eq!(failed.kind(), ErrorKind::Internal);
        let said = format!("{failed:?}");
        assert!(said.contains("the address is corrected, but"), "{said}");
        assert!(said.contains("the sessions cannot be ended"), "{said}");
        assert_eq!(down.ada().await.0, "ada@example.com", "it is saved");
        assert_eq!(down.records().await.len(), 1, "and recorded");
        // A name ends no session, so it is corrected all the same.
        down.correct(name("Ada Lovelace")).await.unwrap();

        let up = down.ending(sessions.clone());
        up.correct(email("ada@example.com")).await.unwrap();
        assert_eq!(sessions.ended_with_links(), [up.ada]);
    }

    #[tokio::test]
    async fn each_correction_is_recorded_and_no_record_says_what_it_was() {
        let traced = TracedChanges::start();
        let harness = Harness::new(FakeAuthorizer::allow_all()).await;

        harness.correct(email("ada@example.com")).await.unwrap();
        harness.correct(name("Ada Lovelace")).await.unwrap();

        let records = harness.records().await;
        assert_eq!(records.len(), 2);
        for record in &records {
            assert_eq!(record.by, Author::System);
            assert_eq!(record.at, Timestamp::UNIX_EPOCH);
            assert_eq!(record.action, "users:CorrectUser");
            assert_eq!(record.resource, authorization::user(harness.ada));
            assert_eq!(record.principal, Some(harness.ada));
            let said = format!("{record:?}");
            assert!(!said.contains("example.com") && !said.contains("Lovelace"));
        }
        assert_eq!(traced.actions(), ["users:CorrectUser", "users:CorrectUser"]);
    }

    #[tokio::test]
    async fn what_sign_up_would_refuse_changes_nothing_and_is_not_recorded() {
        let harness = Harness::new(FakeAuthorizer::allow_all()).await;
        let before = harness.ada().await;

        for (input, code) in [
            (email("ada"), "users.invalid_email"),
            (email("ada\u{200b}@example.com"), "users.invalid_email"),
            (email("Bob@example.com"), "users.email_taken"),
            (name(" "), "users.invalid_name"),
        ] {
            let refused = harness.correct(input).await.unwrap_err();
            assert_eq!(refused.code(), code);
        }

        assert_eq!(harness.ada().await, before);
        assert_eq!(harness.records().await, []);
        assert!(harness.sessions.ended_with_links().is_empty());
    }

    /// Whoever can write to the database can add a user with the id of a
    /// program's account, and what somebody may do goes by their id alone.
    #[tokio::test]
    async fn nobody_gets_the_account_of_a_program_by_a_correction() {
        let harness = Harness::new(FakeAuthorizer::allow_all()).await;
        let before = harness.ada().await;
        let programs = &harness.programs;
        programs.set(harness.ada, OfServiceAccount::Account);

        for input in [email("eve@example.com"), name("Eve")] {
            for refused in [
                harness.correct(input.clone()).await,
                harness.correct_a_person(input).await,
            ] {
                let refused = refused.unwrap_err();
                assert_eq!(refused.code(), "users.id_of_service_account");
                assert_eq!(refused.kind(), ErrorKind::Conflict);
            }
        }

        assert_eq!(harness.ada().await, before);
        assert_eq!(harness.records().await, []);
        assert!(harness.sessions.ended_with_links().is_empty());
    }

    /// They can delete or change the program's account there, too, which takes
    /// away nothing of what it may do. But they can as well add a record, or a
    /// row that does not count, about a person.
    #[tokio::test]
    async fn who_is_only_said_to_be_a_program_is_corrected_once_somebody_has_made_sure() {
        for there_is in [OfServiceAccount::Record, OfServiceAccount::BrokenRow] {
            let harness = Harness::new(FakeAuthorizer::allow_all()).await;
            let before = harness.ada().await;
            harness.programs.set(harness.ada, there_is);

            for input in [email("ada@example.com"), name("Ada Lovelace")] {
                let refused = harness.correct(input).await.unwrap_err();
                assert_eq!(refused.code(), "users.said_to_be_service_account");
                assert_eq!(refused.kind(), ErrorKind::Conflict);
            }
            assert_eq!(harness.ada().await, before);
            assert_eq!(harness.records().await, []);

            let ada = email("ada@example.com");
            harness.correct_a_person(ada).await.unwrap();
            assert_eq!(harness.ada().await.0, "ada@example.com");
        }
    }

    #[tokio::test]
    async fn a_user_who_is_not_there_or_whom_the_caller_may_not_correct_is_not_found() {
        let harness = Harness::new(FakeAuthorizer::allow_all()).await;
        let nobody = harness
            .correct_user
            .execute(
                &Actor::system(),
                Uuid::now_v7(),
                &email("cyd@example.com"),
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(nobody.code(), "users.not_found");
        assert_eq!(harness.records().await, []);

        let harness = Harness::new(FakeAuthorizer::deny_all()).await;
        let stranger = harness
            .correct_user
            .execute(
                &Actor::user(harness.ada),
                harness.ada,
                &email("ada@example.com"),
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(stranger.code(), "users.not_found");
        assert_eq!(harness.ada().await.0, "ada@exmaple.com");
        assert!(harness.sessions.ended_with_links().is_empty());
    }
}
