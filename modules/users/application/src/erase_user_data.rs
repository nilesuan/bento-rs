use std::{fmt, sync::Arc, time::Duration};

use async_trait::async_trait;
use kernel::{
    Actor, AppError, Author, Change, Clock, ErasedUser, Job, JobHandler, Jobs, NewJob, TimeDelta,
    Timestamp, UserEraser,
};
use serde::{Deserialize, Serialize};
use users_domain::{
    Erasures, UserId, UserRepository,
    authorization::{self, DELETE_USER},
    jobs::ERASE_USER_DATA,
};
use uuid::Uuid;

/// What a `users:EraseUserData` job carries: who to erase, as their account
/// named them, and which pass it is. The address is personal data: it waits
/// in the queue only until the job is done, or with the dead job until an
/// admin retries or deletes it, and it is never logged.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UserToErase {
    pub user_id: Uuid,
    pub email: String,
    /// Read just before the account was looked up, so at or before the
    /// moment it was deleted: someone who signs up with the address since
    /// has emails from later.
    pub deleted_at: Timestamp,
    /// Who deleted the user, so that the job records the account's deletion
    /// as theirs if it is the one that deletes it (ADR 0052). A job that an
    /// earlier release queued names no one: the system, then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_by: Option<DeletedBy>,
    /// On the last pass only: when it was due, once nothing that began
    /// while the account existed could still be writing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_pass_at: Option<Timestamp>,
    /// On a last pass that this release queued: its id, which the
    /// erasure's record names while it is the latest, the only one that
    /// erases (ADR 0094). A last pass that an earlier release queued names
    /// none, and erases as it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass: Option<Uuid>,
}

/// An [`Author`], as a job's payload holds it: its kind and its id, as the
/// records of changes store them.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DeletedBy {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<Uuid>,
}

impl DeletedBy {
    pub fn of(author: Author) -> Self {
        Self {
            kind: author.kind().to_owned(),
            id: author.id(),
        }
    }

    /// The author it names, or `None` if its parts make none.
    fn author(&self) -> Option<Author> {
        Author::from_parts(&self.kind, self.id)
    }
}

/// The modules' erasers, in the order they run, each with its module's
/// name, which errors and logs give.
pub type UserErasers = Vec<(&'static str, Arc<dyn UserEraser>)>;

/// The users module's own step of the erasure: deletes the account, if it
/// is still there. [`EraseUserData`] takes it first, through the
/// [`UserEraser`] port, so that `server` can bound it as it bounds the
/// modules' erasers: a users database that stalls then fails this step,
/// and the modules still erase.
///
/// [`DeleteUser`](crate::DeleteUser) deleted the account already, and
/// recorded who did, unless it failed once the job was queued, or the job
/// got there first, or, behind an identity provider, a token that was still
/// good made the account again. Then this step deletes it, and records that
/// as the deletion of whoever asked for the erasure, whom the job carries
/// (ADR 0052). A pass that finds the account gone records nothing.
///
/// Before it deletes anything, it notes the erasure in [`Erasures`], unless
/// it is noted already, so that no account is made under the user's id
/// until the erasure has finished (ADR 0094).
#[derive(Clone)]
pub struct EraseAccount {
    users: Arc<dyn UserRepository>,
    erasures: Arc<dyn Erasures>,
    clock: Arc<dyn Clock>,
}

impl EraseAccount {
    pub fn new(
        users: Arc<dyn UserRepository>,
        erasures: Arc<dyn Erasures>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            users,
            erasures,
            clock,
        }
    }
}

#[async_trait]
impl UserEraser for EraseAccount {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        let id = UserId::from_uuid(user.id);
        // Noted first: once the account is gone, none is made under its id
        // until the erasure has finished.
        self.erasures.begin_erasure(id).await?;
        // Recorded as the deletion of whoever asked for the erasure, though
        // the job carries it out (ADR 0052). Access records its own part of
        // the erasure as the system's.
        let change = Change {
            by: user.deleted_by,
            ..Change::new(
                &Actor::system(),
                DELETE_USER,
                authorization::user(user.id),
                self.clock.now(),
            )
        }
        .principal(user.id);
        if self.users.delete(id, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

/// Runs `users:EraseUserData` jobs, which [`DeleteUser`](crate::DeleteUser)
/// queues: deletes the account, if it is still there, through
/// [`EraseAccount`], then asks every module's [`UserEraser`] to erase what
/// it holds about the user, in the order `server` gives them. Identity
/// comes first, so that the user's tokens stop before the rest is erased.
///
/// Every step runs, even after one fails, so that a module that does not
/// answer, the account's own store included, holds up no other. Then, if
/// any failed, the try fails with an internal error that names them, and
/// the next try runs every step again: each is idempotent, so what was
/// erased stays erased.
///
/// It runs twice. A request or a job that began while the account existed
/// may still write for the user after the first pass: an upload that was
/// storing its content, an order past its check of the customer, a refresh
/// past its check of the account. So the first pass queues the last, which
/// takes the same steps once they have all ended: the longest a request or
/// a job may run, and a minute, later (ADR 0042). It queues it once it has
/// succeeded, and on its first try, once the account is gone, even when a
/// module failed: so that a last pass is set whatever a module does, such
/// as identity's while the list of revoked tokens refuses its script, even
/// if the first pass dies (ADR 0074). A later try that fails queues none,
/// since it cannot tell whether the first did; one that succeeds queues
/// one, due after whatever a step that failed until then, such as the
/// listing of the user's tokens, let begin.
///
/// Each last pass carries an id, and the erasure's record in [`Erasures`]
/// names the one queued the latest, due after every other (ADR 0094). Only
/// that one erases: one that it superseded, retried after a failure,
/// reclaimed from a worker that stopped, or retried by an admin from the
/// dead jobs, erases nothing and succeeds, since the latest, due later,
/// erases all it would, or has. The erasure ends when the latest last pass
/// succeeds after a first pass that has: its record goes, and an account
/// can be made under the user's id again, which no pass of this erasure
/// then changes. A last pass that an earlier release queued carries no id,
/// and erases as it did.
pub struct EraseUserData {
    account: Arc<dyn UserEraser>,
    erasures: Arc<dyn Erasures>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
    erasers: UserErasers,
    /// How long after the first pass the last one runs.
    settle: TimeDelta,
}

impl EraseUserData {
    /// Waited beyond the longest run: for a write that a timeout cut short
    /// to land all the same, and for the clocks of instances to differ.
    const MARGIN: TimeDelta = TimeDelta::minutes(1);

    /// `account` deletes the account: [`EraseAccount`], bounded by `server`
    /// as the modules' erasers are. `erasures` keeps the erasures that have
    /// not finished. `longest_run` is the longest a request or a job may
    /// run before it is stopped: the request timeout, or the longest
    /// timeout of a kind of job, whichever is longer.
    pub fn new(
        account: Arc<dyn UserEraser>,
        erasures: Arc<dyn Erasures>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
        erasers: UserErasers,
        longest_run: Duration,
    ) -> Self {
        let settle = TimeDelta::from_std(longest_run)
            .ok()
            .and_then(|run| run.checked_add(Self::MARGIN))
            .unwrap_or(TimeDelta::MAX);
        Self {
            account,
            erasures,
            jobs,
            clock,
            erasers,
            settle,
        }
    }

    /// Queues the last pass of the erasure whose first pass `erase` is, due
    /// once whatever was running when the account went has ended, makes it
    /// the latest, and returns when it is due. `first_pass_done` says that
    /// the first pass has succeeded.
    async fn queue_last_pass(
        &self,
        erase: &UserToErase,
        first_pass_done: bool,
    ) -> Result<Timestamp, AppError> {
        let at = self
            .clock
            .now()
            .checked_add_signed(self.settle)
            .unwrap_or(Timestamp::MAX);
        let pass = Uuid::now_v7();
        let last = UserToErase {
            last_pass_at: Some(at),
            pass: Some(pass),
            ..erase.clone()
        };
        let job = NewJob::new(ERASE_USER_DATA, &last)?.at(at);
        // The latest first: should queuing it then fail, the passes queued
        // before erase nothing, and the erasure goes on until a later try
        // queues one, or, if the first pass dies, an admin retries it.
        self.erasures
            .set_latest_pass(UserId::from_uuid(erase.user_id), pass, first_pass_done)
            .await?;
        self.jobs.enqueue(job).await?;
        Ok(at)
    }
}

/// The steps that failed in a try, as its error gives them: the modules'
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
        if let Some(pass) = erase.pass {
            let latest = self
                .erasures
                .erasure(UserId::from_uuid(erase.user_id))
                .await?
                .and_then(|erasure| erasure.latest_pass);
            if latest != Some(pass) {
                // A later last pass, due later, erases all this one would,
                // or has, and an account made since the erasure ended is
                // not the one deleted (ADR 0094).
                tracing::info!(
                    user.id = %erase.user_id,
                    "a last pass of a deleted user's erasure that a later one superseded erases nothing"
                );
                return Ok(());
            }
        }
        let user = ErasedUser {
            id: erase.user_id,
            email: erase.email.clone(),
            until: erase.last_pass_at.unwrap_or(erase.deleted_at),
            // An earlier release's job names no one, and parts that make no
            // author name no one either: the system, as before.
            deleted_by: erase
                .deleted_by
                .as_ref()
                .and_then(DeletedBy::author)
                .unwrap_or(Author::System),
        };

        let mut failed = Vec::new();
        // Deleted already, unless the use case failed after queuing this,
        // or, behind an identity provider, a token made it again.
        let account_gone = match self.account.erase_user(&user).await {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    user.id = %user.id,
                    error = ?err,
                    "could not delete the account of a user being erased; the job tries again"
                );
                failed.push("users");
                false
            }
        };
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

        if erase.last_pass_at.is_some() {
            if !failed.is_empty() {
                return Err(AppError::internal(Unerased(failed).to_string()));
            }
            if self
                .erasures
                .end_erasure(UserId::from_uuid(user.id), erase.pass)
                .await?
            {
                tracing::info!(
                    user.id = %user.id,
                    "a deleted user's data is erased in every module; the erasure has finished"
                );
            } else {
                tracing::info!(
                    user.id = %user.id,
                    "a deleted user's data is erased in every module; the erasure goes on until its first pass and its latest last pass have succeeded"
                );
            }
            return Ok(());
        }
        if failed.is_empty() {
            // Their account is gone, and their tokens are refused: what
            // began before now has ended by then. A first try that failed
            // may have queued a last pass already, but a step that failed
            // then, such as the listing of their tokens, may have let
            // something begin since, which this one outwaits.
            let at = self.queue_last_pass(&erase, true).await?;
            tracing::info!(
                user.id = %user.id,
                last_pass_at = %at,
                "a deleted user's data is erased in every module; a last pass erases what is still being written"
            );
            return Ok(());
        }
        // The first try queues the last pass once the account is gone,
        // whatever the modules did, so that one is set even while a module
        // keeps failing, and even if this job dies (ADR 0074). A later try
        // that fails queues none: it cannot tell whether the first did.
        if account_gone && job.attempt() <= 1 {
            match self.queue_last_pass(&erase, false).await {
                Ok(at) => tracing::info!(
                    user.id = %user.id,
                    last_pass_at = %at,
                    "a last pass of a deleted user's erasure is queued, though a step failed; the job tries again"
                ),
                Err(err) => tracing::warn!(
                    user.id = %user.id,
                    error = ?err,
                    "could not queue the last pass of a deleted user's erasure; a later try queues it once every step succeeds"
                ),
            }
        }
        Err(AppError::internal(Unerased(failed).to_string()))
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        Author, ChangeFilter, ErrorKind, FixedClock, Page, PageRequest, SystemClock, Timestamp,
        testing::{FakeJobs, FakeUserEraser},
    };
    use users_domain::{ChangeLog, Email, Erasure, User, jobs::ERASE_USER_DATA};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{RegisterUser, RegisterUserInput};

    const DELETED_AT: &str = "2026-01-01T00:00:00Z";
    /// When the first pass runs, in these tests.
    const NOW: &str = "2026-01-01T00:00:05Z";
    /// The longest a request or a job may run, in these tests.
    const LONGEST_RUN: Duration = Duration::from_secs(60);
    /// The admin who deleted Ada, in these tests.
    const ADMIN: Uuid = Uuid::from_u128(0xad);

    fn job(payload: &str) -> Job {
        try_of(payload, 1)
    }

    /// The `attempt`-th try of a job: 1 for the first.
    fn try_of(payload: &str, attempt: u32) -> Job {
        Job::new(
            Uuid::now_v7(),
            ERASE_USER_DATA,
            payload,
            attempt,
            Timestamp::UNIX_EPOCH,
        )
    }

    /// What a job carries: who to erase, and who deleted them.
    fn payload(id: Uuid) -> String {
        format!(
            r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"{DELETED_AT}","deletedBy":{{"kind":"user","id":"{ADMIN}"}}}}"#
        )
    }

    /// A last pass as the earlier release queued it, without an id.
    fn last_pass(id: Uuid, at: &str) -> String {
        format!(
            r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"{DELETED_AT}","deletedBy":{{"kind":"user","id":"{ADMIN}"}},"lastPassAt":"{at}"}}"#
        )
    }

    /// A last pass as this release queues it: with its id.
    fn last_pass_with_id(id: Uuid, at: &str, pass: Uuid) -> String {
        format!(
            r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"{DELETED_AT}","deletedBy":{{"kind":"user","id":"{ADMIN}"}},"lastPassAt":"{at}","pass":"{pass}"}}"#
        )
    }

    /// The id of the last pass that `queued` is.
    fn pass_of(queued: &NewJob) -> Uuid {
        let last: UserToErase = job(queued.payload()).payload().unwrap();
        last.pass.expect("a last pass of this release has an id")
    }

    async fn erasure_of(erasures: &InMemoryUserRepository, id: Uuid) -> Option<Erasure> {
        erasures.erasure(UserId::from_uuid(id)).await.unwrap()
    }

    fn erased(id: Uuid, until: &str) -> ErasedUser {
        ErasedUser {
            id,
            email: "ada@example.com".to_owned(),
            until: until.parse().unwrap(),
            deleted_by: Author::User(ADMIN),
        }
    }

    fn handler(
        users: Arc<InMemoryUserRepository>,
        jobs: &Arc<FakeJobs>,
        erasers: UserErasers,
    ) -> EraseUserData {
        handler_with(users.clone(), users, jobs, erasers)
    }

    /// With the accounts in `users`, which may not answer, and the
    /// erasures in `erasures`.
    fn handler_with(
        users: Arc<dyn UserRepository>,
        erasures: Arc<InMemoryUserRepository>,
        jobs: &Arc<FakeJobs>,
        erasers: UserErasers,
    ) -> EraseUserData {
        let clock = Arc::new(FixedClock(NOW.parse().unwrap()));
        EraseUserData::new(
            Arc::new(EraseAccount::new(users, erasures.clone(), clock.clone())),
            erasures,
            jobs.clone(),
            clock,
            erasers,
            LONGEST_RUN,
        )
    }

    async fn registered(users: &Arc<InMemoryUserRepository>) -> Uuid {
        RegisterUser::new(users.clone(), users.clone(), Arc::new(SystemClock))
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
        let jobs = Arc::new(FakeJobs::new());
        let handler = handler(
            users.clone(),
            &jobs,
            vec![("identity", identity.clone()), ("orders", orders.clone())],
        );
        let run = job(&payload(ada));

        handler.handle(&run).await.unwrap();
        handler.handle(&run).await.unwrap();

        let first = erased(ada, DELETED_AT);
        assert_eq!(identity.erased(), [first.clone(), first.clone()]);
        assert_eq!(
            orders.erased(),
            [first.clone(), first],
            "what is found by the address alone, only until she was deleted"
        );
        assert_eq!(
            users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
            None,
            "the account goes too, if the use case left it"
        );
        let records = ChangeLog::list(
            &*users,
            &ChangeFilter::default(),
            PageRequest::first(100).unwrap(),
        )
        .await
        .unwrap()
        .into_items();
        let [record] = records
            .try_into()
            .expect("one record, however often it runs");
        assert_eq!(
            (
                record.by,
                record.action.as_str(),
                record.resource,
                record.at,
                record.principal,
            ),
            (
                Author::User(ADMIN),
                "users:DeleteUser",
                format!("urn:bento::users:user/{ada}"),
                NOW.parse().unwrap(),
                Some(ada),
            ),
            "the job deleted the account, for the admin who asked"
        );
    }

    #[tokio::test]
    async fn a_job_that_names_no_one_records_the_deletion_as_the_systems() {
        // An earlier release's job, and one whose parts make no author.
        for deleted_by in ["", r#","deletedBy":{"kind":"user"}"#] {
            let users = Arc::new(InMemoryUserRepository::default());
            let ada = registered(&users).await;
            let eraser = Arc::new(FakeUserEraser::new());
            let jobs = Arc::new(FakeJobs::new());
            let handler = handler(users.clone(), &jobs, vec![("orders", eraser.clone())]);
            let payload = format!(
                r#"{{"userId":"{ada}","email":"ada@example.com","deletedAt":"{DELETED_AT}"{deleted_by}}}"#
            );

            handler.handle(&job(&payload)).await.unwrap();

            let [erased] = eraser.erased().try_into().expect("erased once");
            assert_eq!(erased.deleted_by, Author::System, "{payload}");
            let records = ChangeLog::list(
                &*users,
                &ChangeFilter::default(),
                PageRequest::first(100).unwrap(),
            )
            .await
            .unwrap()
            .into_items();
            let [record] = records.try_into().expect("one record");
            assert_eq!(record.by, Author::System, "{payload}");
        }
    }

    #[tokio::test]
    async fn the_first_pass_queues_the_last_for_when_what_was_running_has_ended() {
        let jobs = Arc::new(FakeJobs::new());
        let eraser = Arc::new(FakeUserEraser::new());
        let users = Arc::new(InMemoryUserRepository::default());
        let handler = handler(users.clone(), &jobs, vec![("orders", eraser)]);
        let ada = Uuid::now_v7();

        handler.handle(&job(&payload(ada))).await.unwrap();

        // Five seconds in, and a minute after the longest run.
        let due = "2026-01-01T00:02:05Z";
        let queued = jobs.enqueued();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind(), ERASE_USER_DATA);
        assert_eq!(queued[0].run_at(), Some(due.parse().unwrap()));
        let pass = pass_of(&queued[0]);
        assert_eq!(queued[0].payload(), last_pass_with_id(ada, due, pass));
        assert_eq!(
            erasure_of(&users, ada).await,
            Some(Erasure {
                first_pass_done: true,
                latest_pass: Some(pass),
            }),
            "the erasure goes on until that last pass has succeeded"
        );
    }

    #[test]
    fn a_payload_holds_its_times_as_it_always_has() {
        // A payload waits with a dead job until an admin retries or deletes
        // it, so a new time type writes the same text, and reads what this
        // one wrote: 0, 3, 6 or 9 digits, the fewest that hold the time
        // (#114).
        let at = |nanos| Timestamp::from_timestamp(1_796_809_691, nanos).unwrap();
        let erase = UserToErase {
            user_id: Uuid::nil(),
            email: "ada@example.com".to_owned(),
            deleted_at: at(123_456_000),
            deleted_by: None,
            last_pass_at: Some(at(120_000_000)),
            pass: None,
        };

        let queued = NewJob::new(ERASE_USER_DATA, &erase).unwrap();

        assert_eq!(
            queued.payload(),
            r#"{"userId":"00000000-0000-0000-0000-000000000000","email":"ada@example.com","deletedAt":"2026-12-09T09:48:11.123456Z","lastPassAt":"2026-12-09T09:48:11.120Z"}"#
        );
        for (time, nanos) in [
            ("2026-12-09T09:48:11Z", 0),
            ("2026-12-09T09:48:11.120Z", 120_000_000),
            ("2026-12-09T09:48:11.123456Z", 123_456_000),
            ("2026-12-09T09:48:11.123456789Z", 123_456_789),
        ] {
            let read: UserToErase = job(&format!(
                r#"{{"userId":"00000000-0000-0000-0000-000000000000","email":"ada@example.com","deletedAt":"{time}","lastPassAt":"{time}"}}"#
            ))
            .payload()
            .unwrap();

            assert_eq!(
                (read.deleted_at, read.last_pass_at),
                (at(nanos), Some(at(nanos))),
                "{time}"
            );
        }
    }

    #[tokio::test]
    async fn the_last_pass_erases_what_came_until_it_was_due_and_ends_the_erasure() {
        let users = Arc::new(InMemoryUserRepository::default());
        // Behind an identity provider, a token that still worked made the
        // account again.
        let ada = registered(&users).await;
        let jobs = Arc::new(FakeJobs::new());
        let (identity, notifications) = (
            Arc::new(FakeUserEraser::new()),
            Arc::new(FakeUserEraser::new()),
        );
        let handler = handler(
            users.clone(),
            &jobs,
            vec![
                ("identity", identity.clone()),
                ("notifications", notifications.clone()),
            ],
        );
        let due = "2026-01-01T00:02:05Z";

        let pass = Uuid::now_v7();
        users
            .set_latest_pass(UserId::from_uuid(ada), pass, true)
            .await
            .unwrap();

        handler
            .handle(&job(&last_pass_with_id(ada, due, pass)))
            .await
            .unwrap();

        assert_eq!(identity.erased(), [erased(ada, due)]);
        assert_eq!(notifications.erased(), [erased(ada, due)]);
        assert_eq!(
            users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
            None
        );
        assert!(jobs.enqueued().is_empty(), "nothing after the last");
        assert_eq!(erasure_of(&users, ada).await, None, "the erasure has ended");
    }

    /// A last pass that the earlier release queued names no pass: it erases
    /// as it did, whatever the erasure's record says. It ends the erasure
    /// only if no last pass of this release is its latest.
    #[tokio::test]
    async fn a_last_pass_that_an_earlier_release_queued_erases_as_it_did() {
        let due = "2026-01-01T00:02:05Z";
        for latest in [None, Some(Uuid::now_v7())] {
            let users = Arc::new(InMemoryUserRepository::default());
            // Behind an identity provider, a token that still worked made
            // the account again.
            let ada = registered(&users).await;
            if let Some(pass) = latest {
                users
                    .set_latest_pass(UserId::from_uuid(ada), pass, true)
                    .await
                    .unwrap();
            }
            let orders = Arc::new(ModuleData::default());
            orders.write(ada);
            let jobs = Arc::new(FakeJobs::new());
            let handler = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);

            handler.handle(&job(&last_pass(ada, due))).await.unwrap();

            assert_eq!(
                users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
                None,
                "{latest:?}"
            );
            assert!(!orders.holds(ada), "{latest:?}");
            assert_eq!(
                erasure_of(&users, ada)
                    .await
                    .map(|erasure| erasure.latest_pass),
                latest.map(Some),
                "the latest last pass ends the erasure: {latest:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_module_that_fails_holds_up_no_other_and_the_job_is_tried_again() {
        let jobs = Arc::new(FakeJobs::new());
        let (files, notifications) = (
            Arc::new(FakeUserEraser::down()),
            Arc::new(FakeUserEraser::new()),
        );
        let handler = handler(
            Arc::new(InMemoryUserRepository::default()),
            &jobs,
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
        assert_eq!(
            jobs.enqueued().len(),
            1,
            "the last pass is set all the same, on the first try"
        );
        let message = Unerased(vec!["files"]).to_string();
        assert!(message.contains("files"), "{message}");
        assert!(!message.contains("ada@example.com"), "{message}");
    }

    /// An account store that does not answer.
    struct AccountsDown;

    fn down() -> AppError {
        AppError::internal("the users database does not answer")
    }

    #[async_trait]
    impl UserRepository for AccountsDown {
        async fn insert(&self, _: &User) -> Result<(), AppError> {
            Err(down())
        }

        async fn find_by_id(&self, _: UserId) -> Result<Option<User>, AppError> {
            Err(down())
        }

        async fn find_by_email(&self, _: &Email) -> Result<Option<User>, AppError> {
            Err(down())
        }

        async fn list(&self, _: PageRequest) -> Result<Page<User>, AppError> {
            Err(down())
        }

        async fn delete(&self, _: UserId, _: &Change) -> Result<bool, AppError> {
            Err(down())
        }
    }

    #[tokio::test]
    async fn the_modules_erase_even_while_the_account_cannot_be_deleted() {
        let jobs = Arc::new(FakeJobs::new());
        let (identity, orders) = (
            Arc::new(FakeUserEraser::new()),
            Arc::new(FakeUserEraser::new()),
        );
        let handler = handler_with(
            Arc::new(AccountsDown),
            Arc::new(InMemoryUserRepository::default()),
            &jobs,
            vec![("identity", identity.clone()), ("orders", orders.clone())],
        );

        let err = handler
            .handle(&job(&payload(Uuid::now_v7())))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(identity.erased().len(), 1);
        assert_eq!(orders.erased().len(), 1);
        assert!(
            jobs.enqueued().is_empty(),
            "no last pass while the account may still be there"
        );
        assert_eq!(
            Unerased(vec!["users"]).to_string(),
            "could not erase the user's data in users; the next try erases it"
        );
    }

    /// What a module keeps about users: its eraser erases it, and a
    /// request that is still running may write it again.
    #[derive(Default)]
    struct ModuleData(std::sync::Mutex<Vec<Uuid>>);

    impl ModuleData {
        fn write(&self, id: Uuid) {
            self.0.lock().unwrap().push(id);
        }

        fn holds(&self, id: Uuid) -> bool {
            self.0.lock().unwrap().contains(&id)
        }
    }

    #[async_trait]
    impl UserEraser for ModuleData {
        async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
            self.0.lock().unwrap().retain(|kept| *kept != user.id);
            Ok(())
        }
    }

    #[tokio::test]
    async fn while_a_module_keeps_failing_one_last_pass_is_set_and_erases_what_came_after_the_first()
     {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let files = Arc::new(ModuleData::default());
        files.write(ada);
        let jobs = Arc::new(FakeJobs::new());
        // As identity's step while the list of revoked tokens refuses its
        // script.
        let identity = Arc::new(FakeUserEraser::down());
        let handler = handler(
            users.clone(),
            &jobs,
            vec![("identity", identity.clone()), ("files", files.clone())],
        );
        let first = payload(ada);

        for attempt in 1..=3 {
            let err = handler.handle(&try_of(&first, attempt)).await.unwrap_err();
            assert_eq!(
                err.kind(),
                ErrorKind::Internal,
                "try {attempt}: tried again"
            );
        }

        assert_eq!(
            users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
            None
        );
        assert!(!files.holds(ada), "the other modules erase all the same");
        let due = "2026-01-01T00:02:05Z";
        let [last] = jobs
            .enqueued()
            .try_into()
            .expect("one last pass, however often the first is tried");
        assert_eq!(last.kind(), ERASE_USER_DATA);
        assert_eq!(last.run_at(), Some(due.parse().unwrap()));
        assert_eq!(last.payload(), last_pass_with_id(ada, due, pass_of(&last)));
        assert_eq!(
            erasure_of(&users, ada).await,
            Some(Erasure {
                first_pass_done: false,
                latest_pass: Some(pass_of(&last)),
            }),
            "the first pass has not succeeded"
        );

        // A request that was running when she was deleted writes for her
        // after the first pass.
        files.write(ada);
        let err = handler
            .handle(&try_of(last.payload(), 1))
            .await
            .unwrap_err();

        assert_eq!(
            err.kind(),
            ErrorKind::Internal,
            "tried again, as identity fails"
        );
        assert!(!files.holds(ada), "the last pass erases it");
        assert_eq!(jobs.enqueued().len(), 1, "a last pass queues nothing");
        assert_eq!(identity.erased().last(), Some(&erased(ada, due)));
    }

    #[tokio::test]
    async fn a_first_pass_that_succeeds_on_a_later_try_queues_the_last_pass_then() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let jobs = Arc::new(FakeJobs::new());
        let orders = Arc::new(FakeUserEraser::new());
        let down = handler_with(
            Arc::new(AccountsDown),
            users.clone(),
            &jobs,
            vec![("orders", orders.clone())],
        );
        let up = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);
        let first = payload(ada);

        down.handle(&try_of(&first, 1)).await.unwrap_err();
        assert!(jobs.enqueued().is_empty(), "the account may still be there");
        up.handle(&try_of(&first, 2)).await.unwrap();

        let [last] = jobs.enqueued().try_into().expect("one last pass");
        assert_eq!(
            last.payload(),
            last_pass_with_id(ada, "2026-01-01T00:02:05Z", pass_of(&last))
        );
        assert_eq!(
            users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
            None
        );
    }

    /// A first try that fails once the account is gone, then one that
    /// succeeds, queue two last passes. The earlier one, held up until the
    /// later one has ended the erasure and the same identity has enrolled
    /// again under the same id, erases nothing (#279).
    #[tokio::test]
    async fn a_last_pass_that_a_later_one_supersedes_erases_nothing_when_it_runs_after_it() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let orders = Arc::new(ModuleData::default());
        let jobs = Arc::new(FakeJobs::new());
        // As identity's step while the list of revoked tokens refuses its
        // script, then once it allows it again.
        let down = handler(
            users.clone(),
            &jobs,
            vec![
                ("identity", Arc::new(FakeUserEraser::down())),
                ("orders", orders.clone()),
            ],
        );
        let up = handler(
            users.clone(),
            &jobs,
            vec![
                ("identity", Arc::new(FakeUserEraser::new())),
                ("orders", orders.clone()),
            ],
        );
        let first = payload(ada);
        down.handle(&try_of(&first, 1)).await.unwrap_err();
        up.handle(&try_of(&first, 2)).await.unwrap();
        let [earlier, later] = jobs
            .enqueued()
            .try_into()
            .expect("a last pass from each of the two tries");
        let register = RegisterUser::new(users.clone(), users.clone(), Arc::new(SystemClock));
        let enrol = || {
            register.execute(RegisterUserInput {
                id: Some(ada),
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
        };
        let refused = enrol().await.unwrap_err();
        assert_eq!(refused.code(), "users.erasure_pending", "{refused:?}");

        up.handle(&try_of(later.payload(), 1)).await.unwrap();
        // The erasure has finished: the same identity enrols again, under
        // the same id, as the provider flow registers it.
        let again = enrol().await.expect("the same identity enrols again");
        assert_eq!(again.id, ada);
        orders.write(ada);
        // The earlier pass, on its next try.
        up.handle(&try_of(earlier.payload(), 2)).await.unwrap();

        assert!(
            users
                .find_by_id(UserId::from_uuid(ada))
                .await
                .unwrap()
                .is_some(),
            "the new account stays"
        );
        assert!(orders.holds(ada), "and so does what it wrote");
        assert_eq!(jobs.enqueued().len(), 2, "a last pass queues nothing");
    }

    #[tokio::test]
    async fn a_payload_without_a_user_can_never_succeed() {
        let eraser = Arc::new(FakeUserEraser::new());
        let jobs = Arc::new(FakeJobs::new());
        let handler = handler(
            Arc::new(InMemoryUserRepository::default()),
            &jobs,
            vec![("orders", eraser.clone())],
        );

        let err = handler.handle(&job("{}")).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Validation, "never tried again");
        assert_eq!(err.code(), "job.invalid_payload");
        assert!(eraser.erased().is_empty());
    }
}
