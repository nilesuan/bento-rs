use std::sync::Arc;

use kernel::{Actor, AppError, Author, Authorizer, Change, Clock, Jobs, NewJob};
use users_domain::{
    Erasures, OfServiceAccount, ServiceAccounts, StoredAddress, UserError, UserId, UserRepository,
    UserSessions,
    authorization::{self, DELETE_USER, GET_USER},
    jobs::ERASE_USER_DATA,
};
use uuid::Uuid;

use crate::erase_user_data::{DeletedBy, UserToErase};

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
/// longer found. Their sessions end just before it ([`UserSessions`]):
/// every access token they hold is refused from then on, though a request
/// that one let in before may still run, for as long as a request may
/// (ADR 0074). The rest of their data, in every module, is erased by a
/// `users:EraseUserData` job ([`EraseUserData`](crate::EraseUserData)),
/// which is queued before the sessions end and the account goes, so that
/// a failure leaves either the account as it was or a job that finishes
/// the work: should the sessions not end, or the account not go, the
/// request fails, and the job does both. The job erases at once, and again
/// once what was running when the account went has ended; it is tried
/// again while a module does not answer, and waits for an admin if it dies
/// (ADR 0042). Before the job is queued, the erasure is noted in
/// [`Erasures`], and the job carries its id: until its latest last pass has
/// succeeded, no account is made under the user's id, and once it has, no
/// pass of it erases (ADR 0094). A note left by a request that failed
/// before the job was queued changes nothing for the account, which keeps
/// its id, and a deletion tried again takes it up.
///
/// The deletion is recorded with the account's, in one transaction: who
/// deleted the user, and when (ADR 0049). A request that finds the account
/// gone when it deletes it records nothing: the one that deleted it did.
/// Should the account outlive a request that queued its erasure, or the job
/// get there first, the job deletes it, and records that as this caller's
/// deletion all the same: it carries who asked for it (ADR 0052).
///
/// Nothing stored of the user has to be readable, so that an admin can be rid
/// of an account that somebody changed in the database (ADR 0184). Where the
/// address is not, nobody can tell which emails went to it, and those that
/// name no account stay until the outbox's own sweep deletes them.
///
/// Where a service account has the id, the user is refused with
/// `users.id_of_service_account` ([`ServiceAccounts`]): somebody wrote them
/// to the database, and the erasure, which goes by the id, would take away
/// what the program may do. That is so also where the account's row does not
/// count, since somebody changed it; and where only the record is left that
/// one was made, if nothing shows either that the user is one: whoever added
/// them may have deleted the row. A user whose address is readable is deleted
/// then, since somebody can add such a record about anyone.
#[derive(Clone)]
pub struct DeleteUser {
    authorizer: Arc<dyn Authorizer>,
    users: Arc<dyn UserRepository>,
    erasures: Arc<dyn Erasures>,
    service_accounts: Arc<dyn ServiceAccounts>,
    sessions: Arc<dyn UserSessions>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl DeleteUser {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        users: Arc<dyn UserRepository>,
        erasures: Arc<dyn Erasures>,
        service_accounts: Arc<dyn ServiceAccounts>,
        sessions: Arc<dyn UserSessions>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            users,
            erasures,
            service_accounts,
            sessions,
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
                Some(&GET_USER.on(resource.clone())),
                UserError::NotFound.into(),
            )
            .await?;
        // Read before the lookup, which finds the account still there, so
        // that it is no later than the deletion, even if another request
        // deletes the account first and its address is taken again: what
        // the outbox holds for that address alone after this is not theirs.
        let deleted_at = self.clock.now();
        let user = UserId::from_uuid(id);
        let address = self.users.address_of(user).await?;
        let address = address.ok_or(UserError::NotFound)?;
        let is_a_programs = match self.service_accounts.with_id(user).await? {
            OfServiceAccount::Account | OfServiceAccount::BrokenRow => true,
            OfServiceAccount::Record => matches!(address, StoredAddress::Unreadable),
            OfServiceAccount::Nothing => false,
        };
        if is_a_programs {
            return Err(UserError::IdOfServiceAccount.into());
        }

        // The erasure is noted first, and the job carries its id: from the
        // moment the account is gone until the erasure has finished, no
        // account is made under its id, which a pass of the erasure would
        // delete, and a pass of an erasure that has finished erases nothing
        // (ADR 0094). A deletion tried again shares the erasure. Should the
        // request fail from here on, the account stays until it is tried
        // again, and the record changes nothing for it: only an id that no
        // account has is refused.
        let erasure = self
            .erasures
            .begin_erasure(user, Uuid::now_v7(), self.clock.now(), None)
            .await?;
        // Then the job: if queuing it fails, the account stays, and the
        // admin can try again. The queue may have taken the job all the
        // same, and then the job erases the user, as they asked. Once it is
        // queued, it finishes the erasure even if ending the sessions or
        // deleting the account here fails.
        let erase = UserToErase {
            user_id: id,
            email: match address {
                StoredAddress::Known(email) => email.as_str().to_owned(),
                StoredAddress::Unreadable => nobodys_address(id),
            },
            deleted_at,
            deleted_by: Some(DeletedBy::of(Author::of(actor))),
            last_pass_at: None,
            erasure: Some(erasure),
            pass: None,
        };
        self.jobs
            .enqueue(NewJob::new(ERASE_USER_DATA, &erase)?)
            .await?;
        // Then the sessions, before the account: a refresh that finds the
        // account still there meanwhile issues a token that is refused too.
        // If they cannot be ended, the request fails here, and the job
        // deletes the account and ends them (ADR 0074).
        self.sessions.end_all(user).await?;
        let change = Change::new(actor, DELETE_USER, resource, deleted_at).principal(id);
        if self.users.delete(user, &change).await? {
            change.trace();
        }
        // By id only: who was deleted, and by whom.
        tracing::info!(
            user.id = %id,
            by = ?actor.principal_id(),
            "user deleted; their data is being erased"
        );
        Ok(())
    }
}

/// An address that nobody can have, for the erasure of a user whose own
/// nobody can read: its job names one, also to a worker of the release before.
fn nobodys_address(id: Uuid) -> String {
    tracing::warn!(
        user.id = %id,
        "nobody can read the address of a user who is deleted: what a module keeps under it \
         alone, such as an email that names no account, is not erased with the rest"
    );
    format!("{id}@lost.invalid")
}

#[cfg(test)]
mod tests {
    use std::{sync::Mutex, time::Duration};

    use kernel::{
        ChangeFilter, ErrorKind, FixedClock, Job, JobHandler, Page, PageRequest, SystemClock,
        TimeDelta, Timestamp,
        testing::{FakeAuthorizer, FakeJobs, TracedChanges},
    };
    use users_domain::{ChangeLog, Corrected, Correction, Email, Erasure, User, UserName};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{
        EndSessions, EraseAccount, EraseUserData, OwnSteps, RegisterUser, RegisterUserInput,
        testing::{Programs, Sessions},
    };

    /// A clock that the test moves on.
    struct MovingClock(Mutex<Timestamp>);

    impl Clock for MovingClock {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap()
        }
    }

    /// What goes otherwise in the store than in memory.
    enum Fault {
        /// The users are found a minute after they were asked for: as when
        /// another request deletes the account meanwhile, and the address is
        /// taken again.
        SlowLookup(Arc<MovingClock>),
        /// Whoever is found is deleted by another request before this one can.
        DeletedMeanwhile,
        /// Nobody can read the address of a user any more.
        Unreadable,
        /// No user can be deleted: as when the database stops answering once
        /// the erasure is queued.
        CannotDelete,
    }

    /// The users, but for a [`Fault`].
    struct Faulty(Arc<InMemoryUserRepository>, Fault);

    #[async_trait::async_trait]
    impl UserRepository for Faulty {
        async fn insert(&self, user: &User) -> Result<(), AppError> {
            self.0.insert(user).await
        }

        async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError> {
            if matches!(self.1, Fault::Unreadable) {
                return Err(AppError::internal("the row does not open"));
            }
            self.0.find_by_id(id).await
        }

        async fn address_of(&self, id: UserId) -> Result<Option<StoredAddress>, AppError> {
            if let Fault::SlowLookup(clock) = &self.1 {
                *clock.0.lock().unwrap() += TimeDelta::minutes(1);
            }
            let found = self.0.address_of(id).await?;
            match &self.1 {
                Fault::DeletedMeanwhile => {
                    let other = Change::new(
                        &Actor::user(Uuid::now_v7()),
                        DELETE_USER,
                        authorization::user(id.as_uuid()),
                        "2026-01-01T00:00:00Z".parse().unwrap(),
                    )
                    .principal(id.as_uuid());
                    assert!(self.0.delete(id, &other).await?);
                    Ok(found)
                }
                Fault::Unreadable => Ok(found.map(|_| StoredAddress::Unreadable)),
                Fault::SlowLookup(_) | Fault::CannotDelete => Ok(found),
            }
        }

        async fn among(&self, ids: &[UserId]) -> Result<Vec<UserId>, AppError> {
            self.0.among(ids).await
        }

        async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError> {
            self.0.find_by_email(email).await
        }

        async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError> {
            UserRepository::list(&*self.0, page).await
        }

        async fn delete(&self, id: UserId, change: &Change) -> Result<bool, AppError> {
            if matches!(self.1, Fault::CannotDelete) {
                return Err(AppError::internal("the users database does not answer"));
            }
            self.0.delete(id, change).await
        }

        async fn correct(
            &self,
            id: UserId,
            correction: &Correction,
            change: &Change,
        ) -> Result<Option<Corrected>, AppError> {
            self.0.correct(id, correction, change).await
        }
    }

    struct Setup {
        users: Arc<InMemoryUserRepository>,
        programs: Arc<Programs>,
        sessions: Arc<Sessions>,
        jobs: Arc<FakeJobs>,
        authorizer: Arc<FakeAuthorizer>,
        ada: Uuid,
    }

    impl Setup {
        async fn new(authorizer: FakeAuthorizer, jobs: FakeJobs) -> Self {
            let users = Arc::new(InMemoryUserRepository::default());
            let ada = RegisterUser::new(
                users.clone(),
                users.clone(),
                Arc::new(SystemClock),
                Duration::from_secs(60),
            )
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
                programs: Arc::default(),
                sessions: Arc::default(),
                jobs: Arc::new(jobs),
                authorizer: Arc::new(authorizer),
                ada,
            }
        }

        fn delete_user(&self) -> DeleteUser {
            self.delete_user_of(self.users.clone())
        }

        fn delete_user_with(&self, fault: Fault) -> DeleteUser {
            self.delete_user_of(Arc::new(Faulty(self.users.clone(), fault)))
        }

        fn delete_user_of(&self, users: Arc<dyn UserRepository>) -> DeleteUser {
            DeleteUser::new(
                self.authorizer.clone(),
                users,
                self.users.clone(),
                self.programs.clone(),
                self.sessions.clone(),
                self.jobs.clone(),
                Arc::new(FixedClock("2026-01-01T00:00:00Z".parse().unwrap())),
            )
        }

        /// Ada's erasure, if it has begun and not ended.
        async fn erasure(&self) -> Option<Erasure> {
            self.users
                .erasure(UserId::from_uuid(self.ada))
                .await
                .unwrap()
        }

        async fn records(&self) -> Vec<Change> {
            ChangeLog::list(
                &*self.users,
                &ChangeFilter::default(),
                PageRequest::first(100).unwrap(),
            )
            .await
            .unwrap()
            .into_items()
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
        let admin = Uuid::now_v7();
        let traced = TracedChanges::start();

        setup
            .delete_user()
            .execute(&Actor::user(admin), setup.ada)
            .await
            .unwrap();

        assert!(!setup.exists(setup.ada).await);
        let erasure = setup
            .erasure()
            .await
            .expect("her erasure has begun: no account is made under her id until it ends");
        assert_eq!(
            (erasure.first_pass_done, erasure.latest_pass),
            (false, None)
        );
        assert_eq!(erasure.id.get_version_num(), 7, "a UUIDv7");
        assert_eq!(setup.sessions.ended(), [setup.ada], "her sessions ended");
        let [record] = setup.records().await.try_into().expect("one record");
        assert_eq!(
            (
                record.by,
                record.action.as_str(),
                record.resource,
                record.at,
                record.related,
                record.principal,
            ),
            (
                Author::User(admin),
                "users:DeleteUser",
                format!("urn:bento::users:user/{}", setup.ada),
                "2026-01-01T00:00:00Z".parse().unwrap(),
                None,
                Some(setup.ada),
            ),
            "who deleted whom, and when"
        );
        assert_eq!(traced.actions(), ["users:DeleteUser"], "and logged");
        let queued = setup.jobs.enqueued();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind(), ERASE_USER_DATA);
        assert_eq!(
            queued[0].payload(),
            format!(
                r#"{{"userId":"{}","email":"ada@example.com","deletedAt":"2026-01-01T00:00:00Z","deletedBy":{{"kind":"user","id":"{admin}"}},"erasure":"{}"}}"#,
                setup.ada, erasure.id
            ),
            "the address as the account kept it, and when it went, which the outbox finds emails \
             by, who deleted it, for the job to record if it deletes the account, and the \
             erasure it begins"
        );
    }

    #[tokio::test]
    async fn the_erasure_looks_for_an_address_exactly_as_it_was_stored() {
        // An earlier release took this one, with its zero-width space, and
        // modules hold it so. People see U+FFFD there.
        let address = "ada\u{200b}@example.com";
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;
        let look_alike = User::register(
            Email::from_stored(address).unwrap(),
            UserName::parse("Ada").unwrap(),
            Timestamp::UNIX_EPOCH,
        );
        setup.users.insert(&look_alike).await.unwrap();

        setup
            .delete_user()
            .execute(&Actor::user(Uuid::now_v7()), look_alike.id().as_uuid())
            .await
            .unwrap();

        let queued = setup.jobs.enqueued();
        let payload = queued[0].payload();
        assert!(
            payload.contains(&format!(r#""email":"{address}""#)),
            "{payload:?}"
        );
    }

    /// Whoever can write to the database can have it that nobody can read a
    /// user's row, and one that they added would stay for good.
    #[tokio::test]
    async fn a_user_of_whom_nothing_can_be_read_is_deleted_all_the_same() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;

        setup
            .delete_user_with(Fault::Unreadable)
            .execute(&Actor::user(Uuid::now_v7()), setup.ada)
            .await
            .unwrap();

        assert!(!setup.exists(setup.ada).await);
        assert_eq!(setup.sessions.ended(), [setup.ada]);
        assert_eq!(setup.records().await.len(), 1);
        let [queued] = setup.jobs.enqueued().try_into().expect("the erasure");
        let erase: UserToErase = Job::new(
            Uuid::now_v7(),
            ERASE_USER_DATA,
            queued.payload(),
            1,
            Timestamp::UNIX_EPOCH,
        )
        .payload()
        .unwrap();
        assert_eq!(erase.user_id, setup.ada);
        assert_eq!(
            erase.email,
            format!("{}@lost.invalid", setup.ada),
            "nobody's: an empty one, or none, would be read as somebody's or not at all"
        );
    }

    /// The erasure goes by the id in every module, and would take away what
    /// the program may do. Whoever added the user can change the row of the
    /// program's account, or delete it, and what it may do stays. But they can
    /// as well add a record of its making about a person.
    #[tokio::test]
    async fn a_user_with_the_id_of_a_program_is_not_deleted() {
        let readable = || None;
        let broken = || Some(Fault::Unreadable);
        for (there_is, fault, is_deleted) in [
            (OfServiceAccount::Account, readable(), false),
            (OfServiceAccount::Account, broken(), false),
            (OfServiceAccount::BrokenRow, readable(), false),
            (OfServiceAccount::BrokenRow, broken(), false),
            (OfServiceAccount::Record, broken(), false),
            (OfServiceAccount::Record, readable(), true),
        ] {
            let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;
            setup.programs.set(setup.ada, there_is);
            let delete_user = match fault {
                Some(fault) => setup.delete_user_with(fault),
                None => setup.delete_user(),
            };

            let admin = Actor::user(Uuid::now_v7());
            let answer = delete_user.execute(&admin, setup.ada).await;

            assert_eq!(setup.exists(setup.ada).await, !is_deleted, "{there_is:?}");
            if is_deleted {
                answer.unwrap();
                continue;
            }
            let refused = answer.unwrap_err();
            assert_eq!(refused.code(), "users.id_of_service_account");
            assert_eq!(refused.kind(), ErrorKind::Conflict);
            assert_eq!(setup.erasure().await, None);
            assert!(setup.sessions.ended().is_empty());
            assert!(setup.jobs.enqueued().is_empty());
        }
    }

    #[tokio::test]
    async fn an_account_the_job_deletes_is_recorded_as_the_callers_deletion() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;
        let admin = Uuid::now_v7();

        let err = setup
            .delete_user_with(Fault::CannotDelete)
            .execute(&Actor::user(admin), setup.ada)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(setup.exists(setup.ada).await, "the request failed");
        assert_eq!(
            setup.sessions.ended(),
            [setup.ada],
            "her sessions ended first"
        );
        assert!(setup.records().await.is_empty());

        let queued = setup.jobs.enqueued();
        let erasure = Job::new(
            Uuid::now_v7(),
            ERASE_USER_DATA,
            queued[0].payload(),
            1,
            Timestamp::UNIX_EPOCH,
        );
        let clock = Arc::new(FixedClock("2026-01-01T00:00:05Z".parse().unwrap()));
        EraseUserData::new(
            OwnSteps {
                sessions: Arc::new(EndSessions::new(setup.sessions.clone())),
                account: Arc::new(EraseAccount::new(setup.users.clone(), clock.clone())),
            },
            setup.users.clone(),
            setup.jobs.clone(),
            clock,
            Vec::new(),
            Duration::from_secs(60),
        )
        .handle(&erasure)
        .await
        .unwrap();

        assert!(!setup.exists(setup.ada).await, "the job deleted it");
        let [record] = setup.records().await.try_into().expect("one record");
        assert_eq!(
            (record.by, record.action.as_str(), record.principal),
            (Author::User(admin), "users:DeleteUser", Some(setup.ada)),
            "the caller's deletion, though the job carried it out"
        );
    }

    #[tokio::test]
    async fn the_time_it_records_is_read_before_the_account_is_found() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;
        let before: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let clock = Arc::new(MovingClock(Mutex::new(before)));
        let slow = Fault::SlowLookup(clock.clone());

        let admin = Uuid::now_v7();
        DeleteUser::new(
            setup.authorizer.clone(),
            Arc::new(Faulty(setup.users.clone(), slow)),
            setup.users.clone(),
            setup.programs.clone(),
            setup.sessions.clone(),
            setup.jobs.clone(),
            clock,
        )
        .execute(&Actor::user(admin), setup.ada)
        .await
        .unwrap();

        let erasure = setup.erasure().await.expect("her erasure").id;
        assert_eq!(
            setup.jobs.enqueued()[0].payload(),
            format!(
                r#"{{"userId":"{}","email":"ada@example.com","deletedAt":"2026-01-01T00:00:00Z","deletedBy":{{"kind":"user","id":"{admin}"}},"erasure":"{erasure}"}}"#,
                setup.ada
            ),
            "no later than the account went, whichever request deleted it: \
             the outbox's emails to the address alone are hers only until then"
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
        assert!(setup.sessions.ended().is_empty());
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
        assert!(denied.sessions.ended().is_empty());
        assert!(allowed.sessions.ended().is_empty());
        assert!(denied.jobs.enqueued().is_empty());
        assert!(allowed.jobs.enqueued().is_empty());
        assert!(denied.records().await.is_empty());
        assert!(allowed.records().await.is_empty());
        assert_eq!(
            denied
                .users
                .erasure(UserId::from_uuid(denied.ada))
                .await
                .unwrap(),
            None,
            "no erasure has begun"
        );
    }

    /// The erasure is noted before its job is queued. When the job cannot
    /// be queued, the request fails, and the account stays as it was: the
    /// note changes nothing for it, since only an id that no account has is
    /// refused, and a deletion tried again takes the erasure up (ADR 0094).
    #[tokio::test]
    async fn the_account_stays_as_it_was_when_the_erasure_cannot_be_queued() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::down()).await;
        let admin = Actor::user(Uuid::now_v7());

        let err = setup
            .delete_user()
            .execute(&admin, setup.ada)
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(
            setup.exists(setup.ada).await,
            "the account stays, so that deleting it again erases everything"
        );
        assert!(setup.sessions.ended().is_empty(), "her tokens still work");
        assert!(setup.records().await.is_empty());
        let noted = setup
            .erasure()
            .await
            .expect("the erasure is noted before its job is queued");
        let registered = RegisterUser::new(
            setup.users.clone(),
            setup.users.clone(),
            Arc::new(SystemClock),
            Duration::from_secs(60),
        )
        .execute(RegisterUserInput {
            id: Some(setup.ada),
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
        })
        .await
        .expect("her account, which the note does not hide");
        assert_eq!(registered.id, setup.ada);

        // Tried again, once the queue answers.
        let jobs = Arc::new(FakeJobs::new());
        DeleteUser::new(
            setup.authorizer.clone(),
            setup.users.clone(),
            setup.users.clone(),
            setup.programs.clone(),
            setup.sessions.clone(),
            jobs.clone(),
            Arc::new(SystemClock),
        )
        .execute(&admin, setup.ada)
        .await
        .unwrap();

        assert!(!setup.exists(setup.ada).await);
        let [first] = jobs.enqueued().try_into().expect("the first pass");
        let erase: UserToErase = Job::new(
            Uuid::now_v7(),
            ERASE_USER_DATA,
            first.payload(),
            1,
            Timestamp::UNIX_EPOCH,
        )
        .payload()
        .unwrap();
        assert_eq!(
            erase.erasure,
            Some(noted.id),
            "the erasure noted before, which a deletion tried again shares"
        );
        assert_eq!(setup.erasure().await, Some(noted));
    }

    #[tokio::test]
    async fn the_job_finishes_the_deletion_when_the_sessions_cannot_end() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;

        let err = DeleteUser::new(
            setup.authorizer.clone(),
            setup.users.clone(),
            setup.users.clone(),
            setup.programs.clone(),
            Arc::new(Sessions::down()),
            setup.jobs.clone(),
            Arc::new(SystemClock),
        )
        .execute(&Actor::user(Uuid::now_v7()), setup.ada)
        .await
        .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(
            setup.exists(setup.ada).await,
            "the account stays, for the job to delete once it has ended her sessions"
        );
        assert!(setup.records().await.is_empty());
        let queued = setup.jobs.enqueued();
        assert_eq!(queued.len(), 1, "the job that finishes the deletion");
        assert_eq!(queued[0].kind(), ERASE_USER_DATA);
    }

    #[tokio::test]
    async fn a_user_another_request_deleted_first_is_recorded_once() {
        let setup = Setup::new(FakeAuthorizer::allow_all(), FakeJobs::new()).await;
        let traced = TracedChanges::start();

        setup
            .delete_user_with(Fault::DeletedMeanwhile)
            .execute(&Actor::user(Uuid::now_v7()), setup.ada)
            .await
            .unwrap();

        let records = setup.records().await;
        assert_eq!(records.len(), 1, "the other request's: {records:?}");
        assert!(traced.actions().is_empty(), "this one recorded nothing");
    }
}
