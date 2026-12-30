use std::{fmt, sync::Arc, time::Duration};

use async_trait::async_trait;
use kernel::{
    Actor, AppError, Author, Change, Clock, ErasedUser, Job, JobHandler, Jobs, NewJob, TimeDelta,
    Timestamp, UserEraser,
};
use serde::{Deserialize, Serialize};
use users_domain::{
    Erasures, LastPass, UserId, UserRepository, UserSessions,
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
    /// The id of the erasure that the pass belongs to, which the request
    /// that deleted the account noted in [`Erasures`] before it queued the
    /// first pass: a first pass erases only while the erasure's record
    /// names it, so that one run again once the erasure has finished
    /// changes nothing (ADR 0094). A first pass that an earlier release
    /// queued names none: it notes the erasure itself, and erases as it
    /// did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erasure: Option<Uuid>,
    /// On a last pass that this release queued: its id, which the
    /// erasure's record names while it is the latest, the only one that
    /// erases (ADR 0094). A last pass that an earlier release queued names
    /// none, and erases as it did; it ends only an erasure that has no
    /// latest last pass and began before it was due, its `last_pass_at`.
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

/// The users module's own steps of the erasure, which [`EraseUserData`]
/// takes in this order, before it asks the modules' erasers. Each goes
/// through the [`UserEraser`] port, so that `framework` can bound it as it
/// bounds those.
#[derive(Clone)]
pub struct OwnSteps {
    /// Ends the user's sessions: [`EndSessions`].
    pub sessions: Arc<dyn UserEraser>,
    /// Deletes the account: [`EraseAccount`].
    pub account: Arc<dyn UserEraser>,
}

/// The users module's first step of the erasure: ends the user's sessions,
/// through the [`UserSessions`] port, before [`EraseAccount`] deletes the
/// account. A token that still works once the account has gone keeps every
/// right that its roles give, and a worker may take the job before
/// [`DeleteUser`](crate::DeleteUser), which queued it, has ended them
/// (ADR 0144).
#[derive(Clone)]
pub struct EndSessions {
    sessions: Arc<dyn UserSessions>,
}

impl EndSessions {
    pub fn new(sessions: Arc<dyn UserSessions>) -> Self {
        Self { sessions }
    }
}

#[async_trait]
impl UserEraser for EndSessions {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.sessions.end_all(UserId::from_uuid(user.id)).await
    }
}

/// The users module's own step that deletes the account, if it is still
/// there. [`EraseUserData`] takes it once [`EndSessions`] has ended the
/// user's sessions, or failed to. A pass of this release reads the
/// erasure's record in [`Erasures`] before any step: while the users
/// database does not answer, it fails its try there, and no module erases.
/// Only a pass that an earlier release queued still has the modules erase
/// then: without this step, for a first pass, which cannot note the
/// erasure, or with this step failing, for a last pass, which reads no
/// record.
///
/// [`DeleteUser`](crate::DeleteUser) deleted the account already, and
/// recorded who did, unless it failed once the job was queued, or the job
/// got there first. No account is made under the id while the record holds
/// it (ADR 0094); during a rollout, though, an instance of the earlier
/// release, which does not read the record, may make it again for a
/// provider's token that was still good. Then this step deletes it, and
/// records that as the deletion of whoever asked for the erasure, whom the
/// job carries (ADR 0052). A pass that finds the account gone records
/// nothing.
///
/// [`EraseUserData`] runs it only once the erasure is noted in
/// [`Erasures`], and only for a pass of the erasure that the record names,
/// while it has not ended (ADR 0094).
#[derive(Clone)]
pub struct EraseAccount {
    users: Arc<dyn UserRepository>,
    clock: Arc<dyn Clock>,
}

impl EraseAccount {
    pub fn new(users: Arc<dyn UserRepository>, clock: Arc<dyn Clock>) -> Self {
        Self { users, clock }
    }
}

#[async_trait]
impl UserEraser for EraseAccount {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        let id = UserId::from_uuid(user.id);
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
/// queues: ends the user's sessions, then deletes the account, if it is
/// still there, by its [`OwnSteps`], then asks every module's
/// [`UserEraser`] to erase what it holds about the user, in the order
/// `framework` gives them. Identity comes first: it stops the user's tokens
/// again before the rest is erased, or for the first time, where the
/// sessions could not be ended.
///
/// Every step runs, even after one fails, so that a module that does not
/// answer, the account's own store included, holds up no other. Then, if
/// any failed, the try fails with an internal error that names them, and
/// the next try runs every step again: each is idempotent, so what was
/// erased stays erased. Sessions that could not be ended alone fail no
/// try: identity's step, which does the same, decides.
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
/// if the first pass dies (ADR 0074). A later try that fails, once the
/// account is gone, queues one only while the erasure's record, below,
/// names no last pass, as when a worker of an earlier release ran the first
/// try during the rollout; one that succeeds queues one, due after whatever
/// a step that failed until then, such as the listing of the user's tokens,
/// let begin.
///
/// Each erasure has a record in [`Erasures`], which the request notes
/// before it queues the first pass, and whose id the first pass carries
/// (ADR 0094). A first pass erases only while the record names its erasure
/// and it has not ended: one that runs again once the erasure has finished,
/// as when its worker stopped before it could say that it had succeeded, or
/// a queue delivered it twice, erases nothing and succeeds. Each last pass
/// carries an id too, and the record names the one queued the latest, due
/// after every other. Only that one erases, while the erasure has not
/// ended: one that it superseded, retried after a failure, reclaimed from a
/// worker that stopped, or retried by an admin from the dead jobs, erases
/// nothing and succeeds, since the latest, due later, erases all it would,
/// or has. No pass makes the record again. The erasure ends when the latest
/// last pass succeeds after a first pass that has, or when a last pass that
/// an earlier release queued succeeds, as below. Its record is kept,
/// ended, and no account is made under the user's id until the time that a
/// last pass waits has passed again: by then every try of a pass that read
/// the record before it ended, such as a second copy of the latest last
/// pass that a queue handed out twice, or a first pass that began before,
/// has ended, or been stopped at its timeout. An account made after that is
/// changed by no pass of this erasure, but by a try that runs past its own
/// timeout, as in a process frozen past it. The retention sweep then
/// deletes the record ([`DeleteEndedErasures`](crate::DeleteEndedErasures)).
/// A pass reads the record as it begins, so it fails its try, and erases
/// nothing, while the record cannot be read.
///
/// A first pass that an earlier release queued carries no erasure id: it
/// notes the erasure itself, before the account goes, and erases as it
/// did. Each run of it, in the same write, makes the erasure's latest last
/// pass one that no job carries, unless one is set while no run has
/// succeeded, such as the last pass that its failed first try queued, which
/// erases: so only a last pass that a run queues ends the erasure, once a
/// run has succeeded, and a try that fails after that holds it again until
/// a run succeeds once more. Ended before, the erasure would free the id,
/// and that run's next try, noting another erasure, would delete an account
/// made since under the id. A run after which no try comes holds it for
/// good, with no job left, until an admin releases the id (RB-05 step 6):
/// as when SQS hands such a pass out twice, the second copy begins after
/// the first has succeeded, so that the last pass the first queued erases
/// nothing, and its worker stops mid-try once the first has deleted the
/// message. A failed try is tried again: SQS and RabbitMQ send a new
/// message for it, and Postgres keeps the job for the copy that holds it.
///
/// A last pass that an earlier release queued carries no id either, and
/// erases as it did. It ends the erasure only if no last pass is its
/// latest, as when a worker of the earlier release ran the first pass of a
/// deletion that this release noted to success, and the erasure began
/// before that pass was due: a later erasure of the id, such as that of an
/// account made since under it and deleted in turn, goes on, and its own
/// passes erase what that account made, and end it. Such a worker queues
/// one at a first try that fails too, once the account is gone; a try of
/// that first pass that fails here then sets a last pass, so that this one
/// ends nothing. Run before any try here has found the account gone,
/// though, it ends the erasure as after a first pass that succeeded, which
/// the record cannot tell it from: the first pass's next try finds the
/// erasure finished, erases nothing and queues no last pass, so what a
/// request still running wrote after this one ran stays (ADR 0094).
pub struct EraseUserData {
    own: OwnSteps,
    erasures: Arc<dyn Erasures>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
    erasers: UserErasers,
    /// How long after the first pass the last one runs.
    settle: TimeDelta,
}

impl EraseUserData {
    /// `own` ends the user's sessions and deletes the account:
    /// [`EndSessions`] and [`EraseAccount`], each bounded by `framework` as
    /// the modules' erasers are. `erasures` keeps the users' erasures.
    /// `longest_run` is the longest a request or a job may run before it is
    /// stopped: the request timeout, or the longest timeout of a kind of
    /// job, whichever is longer.
    pub fn new(
        own: OwnSteps,
        erasures: Arc<dyn Erasures>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
        erasers: UserErasers,
        longest_run: Duration,
    ) -> Self {
        Self {
            own,
            erasures,
            jobs,
            clock,
            erasers,
            settle: settle(longest_run),
        }
    }

    /// Queues the last pass of the erasure `erasure`, whose first pass
    /// `erase` is, due once whatever was running when the account went has
    /// ended, makes it the latest, and returns when it is due: `None`, and
    /// nothing queued, once that erasure has ended. `first_pass_done` says
    /// that the first pass has succeeded.
    async fn queue_last_pass(
        &self,
        erase: &UserToErase,
        erasure: Uuid,
        first_pass_done: bool,
    ) -> Result<Option<Timestamp>, AppError> {
        let at = self
            .clock
            .now()
            .checked_add_signed(self.settle)
            .unwrap_or(Timestamp::MAX);
        let pass = Uuid::now_v7();
        let last = UserToErase {
            last_pass_at: Some(at),
            erasure: Some(erasure),
            pass: Some(pass),
            ..erase.clone()
        };
        let job = NewJob::new(ERASE_USER_DATA, &last)?.at(at);
        // The latest first: should queuing it then fail, the passes queued
        // before erase nothing, and the erasure goes on until a later try
        // queues one, or, if the first pass dies, an admin retries it.
        if !self
            .erasures
            .set_latest_pass(
                UserId::from_uuid(erase.user_id),
                erasure,
                pass,
                first_pass_done,
            )
            .await?
        {
            return Ok(None);
        }
        self.jobs.enqueue(job).await?;
        Ok(Some(at))
    }
}

/// How long whatever was running at a moment may still run after it, at
/// most: the longest a request or a job may run, `longest_run`, and a
/// minute, for a write that a timeout cut short to land all the same, and
/// for the clocks of instances to differ. The last pass of an erasure is due
/// that long after its first pass, and the id of a user whose erasure has
/// ended stays refused that long after it ended, so that every try of a
/// pass that read its record before then is over (ADR 0094).
pub(crate) fn settle(longest_run: Duration) -> TimeDelta {
    const MARGIN: TimeDelta = TimeDelta::minutes(1);
    TimeDelta::from_std(longest_run)
        .ok()
        .and_then(|run| run.checked_add(MARGIN))
        .unwrap_or(TimeDelta::MAX)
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
        let mut erase: UserToErase = job.payload()?;
        let id = UserId::from_uuid(erase.user_id);
        let mut failed = Vec::new();
        // Whether the record that a first pass of this release read names no
        // last pass: a try of it that fails once the account is gone then
        // queues one, whichever try it is (ADR 0094).
        let mut names_no_last_pass = false;
        if let Some(pass) = erase.pass {
            let latest = self
                .erasures
                .erasure(id)
                .await?
                .filter(|erasure| !erasure.ended)
                .and_then(|erasure| erasure.latest_pass);
            if latest != Some(pass) {
                // A later last pass, due later, erases all this one would,
                // or has; or this one, or a later one, has ended the
                // erasure, and an account made since under the id is not
                // the one deleted (ADR 0094).
                tracing::info!(
                    user.id = %erase.user_id,
                    "a last pass of a deleted user's erasure that a later one superseded, or that has ended, erases nothing"
                );
                return Ok(());
            }
        } else if erase.last_pass_at.is_none() {
            match erase.erasure {
                Some(erasure) => match self.erasures.erasure(id).await? {
                    Some(noted) if noted.id == erasure && !noted.ended => {
                        names_no_last_pass = noted.latest_pass.is_none();
                    }
                    _ => {
                        // Its erasure has finished, and an account made
                        // since under the id is not the one deleted; or
                        // another erasure, of such an account, has begun,
                        // whose own passes erase it (ADR 0094).
                        tracing::info!(
                            user.id = %erase.user_id,
                            erasure.id = %erasure,
                            "a first pass of a deleted user's erasure that has finished, or that another has replaced, erases nothing"
                        );
                        return Ok(());
                    }
                },
                // Queued by an earlier release, whose request noted
                // nothing: it notes the erasure before the account goes,
                // and is a pass of that erasure from then on. Each run
                // makes the erasure's latest last pass one that no job
                // carries, in the same write, unless one is set while no
                // run has succeeded, such as the one that its failed first
                // try queued: no last pass that names none, as the earlier
                // release queues one at its first try, ends the erasure,
                // and only one that a run queues does, once a run has
                // succeeded. Ended before, the erasure would free the id,
                // and this pass's next try, noting another, would delete an
                // account made since under it (ADR 0094).
                None => match self
                    .erasures
                    .begin_erasure(id, Uuid::now_v7(), self.clock.now(), Some(Uuid::now_v7()))
                    .await
                {
                    Ok(erasure) => erase.erasure = Some(erasure),
                    Err(err) => {
                        tracing::warn!(
                            user.id = %erase.user_id,
                            error = ?err,
                            "could not note the erasure of a deleted user, so the account stays until a try notes it; the job tries again"
                        );
                        failed.push("users");
                    }
                },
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

        // Before the account goes: a token that works once it has keeps the
        // rights of a user whom nobody finds any more. The request ends
        // them too, but a worker may take this job before it has. Sessions
        // that cannot be ended hold up nothing, since an account that stayed
        // could sign in again: their tokens expire within the hour, and
        // identity's step below tries once more, and fails the try if it
        // cannot either (ADR 0144).
        if let Err(err) = self.own.sessions.erase_user(&user).await {
            tracing::warn!(
                user.id = %user.id,
                error = ?err,
                "could not end the sessions of a user being erased before their account goes; identity's step tries again"
            );
        }
        // Deleted already, unless the use case failed after queuing this,
        // or, behind an identity provider, a token made it again. Not
        // without the erasure's record, which must hold the id first.
        let account_gone = failed.is_empty()
            && match self.own.account.erase_user(&user).await {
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

        if let Some(due) = erase.last_pass_at {
            if !failed.is_empty() {
                return Err(AppError::internal(Unerased(failed).to_string()));
            }
            // One that an earlier release queued names no pass: it stands
            // for an erasure that began before it was due, not for a later
            // one of the same id, whose own passes end it.
            let pass = erase.pass.map_or(LastPass::Unnamed(due), LastPass::Named);
            if self.erasures.end_erasure(id, pass).await? {
                tracing::info!(
                    user.id = %user.id,
                    "a deleted user's data is erased in every module; the erasure has finished"
                );
            } else {
                match self.erasures.erasure(id).await {
                    // A last pass that an earlier release queued, for a
                    // deletion that it served, its first pass included,
                    // which noted nothing; or one run again once the sweep
                    // has deleted the record of its erasure: none goes on.
                    Ok(None) => tracing::info!(
                        user.id = %user.id,
                        "a deleted user's data is erased in every module; no erasure of the user is noted, so none goes on"
                    ),
                    Ok(Some(_)) => tracing::info!(
                        user.id = %user.id,
                        "a deleted user's data is erased in every module; the erasure goes on until its first pass and its latest last pass have succeeded, unless another run of this pass has ended it"
                    ),
                    // It has erased all it would: only what it says of the
                    // erasure is unknown.
                    Err(err) => tracing::warn!(
                        user.id = %user.id,
                        error = ?err,
                        "a deleted user's data is erased in every module, but whether its erasure goes on could not be read"
                    ),
                }
            }
            return Ok(());
        }
        // A first pass, of the erasure that its record names, unless noting
        // it failed, which fails the try.
        let Some(erasure) = erase.erasure else {
            return Err(AppError::internal(Unerased(failed).to_string()));
        };
        if failed.is_empty() {
            // Their account is gone, and their tokens are refused: what
            // began before now has ended by then. A first try that failed
            // may have queued a last pass already, but a step that failed
            // then, such as the listing of their tokens, may have let
            // something begin since, which this one outwaits.
            match self.queue_last_pass(&erase, erasure, true).await? {
                Some(at) => tracing::info!(
                    user.id = %user.id,
                    last_pass_at = %at,
                    "a deleted user's data is erased in every module; a last pass erases what is still being written"
                ),
                None => finished_meanwhile(user.id, erasure),
            }
            return Ok(());
        }
        // The first try queues the last pass once the account is gone,
        // whatever the modules did, so that one is set even while a module
        // keeps failing, and even if this job dies (ADR 0074). So does a
        // later try that read a record naming no last pass, as when a worker
        // of an earlier release ran the first try during the rollout: else
        // the last pass that names none, which that try queued, would end
        // the erasure though no first pass had succeeded, and this pass's
        // next try would find it finished, erase nothing and queue no last
        // pass (ADR 0094). A later try of a first pass that an earlier
        // release queued queues none: noting its erasure set a last pass.
        if account_gone && (job.attempt() <= 1 || names_no_last_pass) {
            match self.queue_last_pass(&erase, erasure, false).await {
                Ok(Some(at)) => tracing::info!(
                    user.id = %user.id,
                    last_pass_at = %at,
                    "a last pass of a deleted user's erasure is queued, though a step failed; the job tries again"
                ),
                Ok(None) => finished_meanwhile(user.id, erasure),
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

/// Logs that the erasure `erasure` of the user `id` ended while a first
/// pass of it ran: the pass queues no last pass, since no pass of that
/// erasure erases any more.
fn finished_meanwhile(id: Uuid, erasure: Uuid) {
    tracing::info!(
        user.id = %id,
        erasure.id = %erasure,
        "a deleted user's erasure finished while a first pass of it ran, which queues no last pass"
    );
}

#[cfg(test)]
mod tests {
    use std::{
        pin::Pin,
        sync::{LazyLock, Mutex},
    };

    use kernel::{
        Author, ChangeFilter, ErrorKind, FixedClock, Page, PageRequest, SystemClock, Timestamp,
        testing::{FakeAuthorizer, FakeJobs, FakeUserEraser},
    };
    use tracing::instrument::WithSubscriber as _;
    use users_domain::{
        ChangeLog, Corrected, Correction, Email, Erasure, StoredAddress, User,
        jobs::ERASE_USER_DATA,
    };
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{
        DeleteUser, RegisterUser, RegisterUserInput,
        testing::{ManualClock, Programs, Sessions},
    };

    const DELETED_AT: &str = "2026-01-01T00:00:00Z";
    /// When the first pass runs, in these tests.
    const NOW: &str = "2026-01-01T00:00:05Z";
    /// The longest a request or a job may run, in these tests.
    const LONGEST_RUN: Duration = Duration::from_secs(60);
    /// How long after the first pass the last is due, and how long after
    /// the erasure has ended its id stays refused, in these tests.
    const SETTLE: TimeDelta = TimeDelta::minutes(2);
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

    /// What a first pass that an earlier release queued carries: who to
    /// erase, and who deleted them, but no erasure.
    fn payload(id: Uuid) -> String {
        format!(
            r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"{DELETED_AT}","deletedBy":{{"kind":"user","id":"{ADMIN}"}}}}"#
        )
    }

    /// What a first pass carries, as this release queues it: and the id of
    /// its erasure.
    fn first_pass(id: Uuid, erasure: Uuid) -> String {
        format!(
            r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"{DELETED_AT}","deletedBy":{{"kind":"user","id":"{ADMIN}"}},"erasure":"{erasure}"}}"#
        )
    }

    /// Begins the erasure of `id`, as the request that deletes the user
    /// does, and returns its id.
    async fn begun(erasures: &InMemoryUserRepository, id: Uuid) -> Uuid {
        erasures
            .begin_erasure(
                UserId::from_uuid(id),
                Uuid::now_v7(),
                DELETED_AT.parse().unwrap(),
                None,
            )
            .await
            .unwrap()
    }

    /// A last pass as the earlier release queued it, without an id.
    fn last_pass(id: Uuid, at: &str) -> String {
        format!(
            r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"{DELETED_AT}","deletedBy":{{"kind":"user","id":"{ADMIN}"}},"lastPassAt":"{at}"}}"#
        )
    }

    /// A last pass as this release queues it: with its erasure's id, and
    /// its own.
    fn last_pass_with_id(id: Uuid, at: &str, erasure: Uuid, pass: Uuid) -> String {
        format!(
            r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"{DELETED_AT}","deletedBy":{{"kind":"user","id":"{ADMIN}"}},"lastPassAt":"{at}","erasure":"{erasure}","pass":"{pass}"}}"#
        )
    }

    /// The id of the last pass that `queued` is.
    fn pass_of(queued: &NewJob) -> Uuid {
        let last: UserToErase = job(queued.payload()).payload().unwrap();
        last.pass.expect("a last pass of this release has an id")
    }

    /// The id of the erasure that the pass `queued` belongs to.
    fn erasure_in(queued: &NewJob) -> Uuid {
        let pass: UserToErase = job(queued.payload()).payload().unwrap();
        pass.erasure
            .expect("a pass of this release names its erasure")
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
        erasures: Arc<dyn Erasures>,
        jobs: &Arc<FakeJobs>,
        erasers: UserErasers,
    ) -> EraseUserData {
        let clock = Arc::new(FixedClock(NOW.parse().unwrap()));
        let own = OwnSteps {
            sessions: Arc::new(EndSessions::new(Arc::new(Sessions::default()))),
            account: Arc::new(EraseAccount::new(users, clock.clone())),
        };
        EraseUserData::new(own, erasures, jobs.clone(), clock, erasers, LONGEST_RUN)
    }

    async fn registered(users: &Arc<InMemoryUserRepository>) -> Uuid {
        RegisterUser::new(
            users.clone(),
            users.clone(),
            Arc::new(SystemClock),
            LONGEST_RUN,
        )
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
        let run = job(&first_pass(ada, begun(&users, ada).await));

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

    /// Deletes the account as [`EraseAccount`] does, and notes whose
    /// sessions had ended when it was asked to.
    struct Watched {
        account: EraseAccount,
        sessions: Arc<Sessions>,
        ended_before: Mutex<Vec<Vec<Uuid>>>,
    }

    #[async_trait]
    impl UserEraser for Watched {
        async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
            let ended = self.sessions.ended();
            self.ended_before.lock().unwrap().push(ended);
            self.account.erase_user(user).await
        }
    }

    /// Runs a first pass of the erasure of Ada, whose sessions `sessions`
    /// ends, or cannot, with `identity` as the one module's eraser. Returns
    /// the users, her id, whose sessions had ended when each deletion of the
    /// account began, and how the pass ended.
    async fn erased_with(
        sessions: Sessions,
        identity: Arc<FakeUserEraser>,
    ) -> (
        Arc<InMemoryUserRepository>,
        Uuid,
        Vec<Vec<Uuid>>,
        Result<(), AppError>,
    ) {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let erasure = begun(&users, ada).await;
        let clock = Arc::new(FixedClock(NOW.parse().unwrap()));
        let sessions = Arc::new(sessions);
        let account = Arc::new(Watched {
            account: EraseAccount::new(users.clone(), clock.clone()),
            sessions: sessions.clone(),
            ended_before: Mutex::default(),
        });

        let ran = EraseUserData::new(
            OwnSteps {
                sessions: Arc::new(EndSessions::new(sessions)),
                account: account.clone(),
            },
            users.clone(),
            Arc::new(FakeJobs::new()),
            clock,
            vec![("identity", identity)],
            LONGEST_RUN,
        )
        .handle(&job(&first_pass(ada, erasure)))
        .await;

        let ended_before = std::mem::take(&mut *account.ended_before.lock().unwrap());
        (users, ada, ended_before, ran)
    }

    /// A worker that takes the job before the request that queued it has
    /// ended the user's sessions ends them itself, before it deletes the
    /// account: no token of theirs works once nobody finds them (ADR 0144).
    #[tokio::test]
    async fn the_users_sessions_end_before_their_account_goes() {
        let identity = Arc::new(FakeUserEraser::new());

        let (users, ada, ended_before, ran) =
            erased_with(Sessions::default(), identity.clone()).await;

        ran.unwrap();
        assert_eq!(ended_before, [[ada]], "hers, before her account went");
        let found = users.find_by_id(UserId::from_uuid(ada)).await.unwrap();
        assert_eq!(found, None, "then the account");
        assert_eq!(identity.erased().len(), 1, "then what the modules hold");
    }

    /// Sessions that cannot be ended hold up nothing: an account that
    /// stayed could sign in again, and what it holds would stay too.
    /// Identity's step, which ends them once more, says whether the job
    /// tries again (ADR 0144).
    #[tokio::test]
    async fn sessions_that_cannot_be_ended_hold_up_neither_the_account_nor_the_modules() {
        let identity = Arc::new(FakeUserEraser::new());

        let (users, ada, ended_before, ran) = erased_with(Sessions::down(), identity.clone()).await;

        ran.expect("identity's step ended them");
        assert_eq!(ended_before, [Vec::<Uuid>::new()], "none had ended");
        let found = users.find_by_id(UserId::from_uuid(ada)).await.unwrap();
        assert_eq!(found, None);
        assert_eq!(identity.erased().len(), 1);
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
        let erasure = begun(&users, ada).await;

        handler
            .handle(&job(&first_pass(ada, erasure)))
            .await
            .unwrap();

        // Five seconds in, and a minute after the longest run.
        let due = "2026-01-01T00:02:05Z";
        let queued = jobs.enqueued();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind(), ERASE_USER_DATA);
        assert_eq!(queued[0].run_at(), Some(due.parse().unwrap()));
        let pass = pass_of(&queued[0]);
        assert_eq!(
            queued[0].payload(),
            last_pass_with_id(ada, due, erasure, pass)
        );
        assert_eq!(
            erasure_of(&users, ada).await,
            Some(Erasure {
                id: erasure,
                first_pass_done: true,
                latest_pass: Some(pass),
                ended: false,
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
            erasure: None,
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

        let (erasure, pass) = (begun(&users, ada).await, Uuid::now_v7());
        assert!(
            users
                .set_latest_pass(UserId::from_uuid(ada), erasure, pass, true)
                .await
                .unwrap()
        );

        handler
            .handle(&job(&last_pass_with_id(ada, due, erasure, pass)))
            .await
            .unwrap();

        assert_eq!(identity.erased(), [erased(ada, due)]);
        assert_eq!(notifications.erased(), [erased(ada, due)]);
        assert_eq!(
            users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
            None
        );
        assert!(jobs.enqueued().is_empty(), "nothing after the last");
        assert_eq!(
            erasure_of(&users, ada).await,
            Some(Erasure {
                id: erasure,
                first_pass_done: true,
                latest_pass: Some(pass),
                ended: true,
            }),
            "the erasure has ended, and its record is kept a while"
        );
    }

    /// A last pass that the earlier release queued names no pass: it erases
    /// as it did, whatever the erasure's record says, and notes none. It
    /// ends the erasure only if no last pass of this release is its latest,
    /// and the erasure began before the pass was due: as when a worker of
    /// the earlier release ran the first pass of a deletion that this
    /// release's request noted.
    #[tokio::test]
    async fn a_last_pass_that_an_earlier_release_queued_erases_as_it_did() {
        let due = "2026-01-01T00:02:05Z";
        for (noted, latest) in [(false, None), (true, None), (true, Some(Uuid::now_v7()))] {
            let users = Arc::new(InMemoryUserRepository::default());
            // Behind an identity provider, a token that still worked made
            // the account again.
            let ada = registered(&users).await;
            if noted {
                let erasure = begun(&users, ada).await;
                if let Some(pass) = latest {
                    assert!(
                        users
                            .set_latest_pass(UserId::from_uuid(ada), erasure, pass, true)
                            .await
                            .unwrap()
                    );
                }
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
                    .filter(|erasure| !erasure.ended)
                    .map(|erasure| erasure.latest_pass),
                latest.map(Some),
                "only the latest last pass ends the erasure: {noted}, {latest:?}"
            );
        }
    }

    /// The messages of the events logged in a future that has its
    /// [`subscriber`](Self::subscriber).
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<(tracing::Level, String)>>>);

    /// Two subscribers that listen to everything, and keep nothing.
    /// `tracing` asks who listens to a call site once, as it is first
    /// reached, and keeps the answer. While the process has one subscriber,
    /// it asks only the thread that gets there, which may be another test's,
    /// without any: the event would then be lost to the test that looks for
    /// it. With these it asks them all.
    static LISTENERS: LazyLock<[tracing::Dispatch; 2]> =
        LazyLock::new(|| [(); 2].map(|()| tracing::Dispatch::new(Logged::default())));

    impl Logged {
        fn subscriber(&self) -> tracing::Dispatch {
            LazyLock::force(&LISTENERS);
            tracing::Dispatch::new(self.clone())
        }

        fn messages(&self) -> Vec<String> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .map(|(_, message)| message.clone())
                .collect()
        }

        /// The messages of the events logged at `level`.
        fn at(&self, level: tracing::Level) -> Vec<String> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .filter(|(at, _)| *at == level)
                .map(|(_, message)| message.clone())
                .collect()
        }
    }

    impl tracing::Subscriber for Logged {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            struct Message(Option<String>);

            impl tracing::field::Visit for Message {
                fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
                    if field.name() == "message" {
                        self.0 = Some(format!("{value:?}"));
                    }
                }
            }

            let mut message = Message(None);
            event.record(&mut message);
            let level = *event.metadata().level();
            self.0
                .lock()
                .unwrap()
                .extend(message.0.map(|message| (level, message)));
        }

        fn enter(&self, _: &tracing::span::Id) {}

        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// A last pass says whether the erasure has finished, goes on, or was
    /// never noted: as for a last pass that the earlier release queued for
    /// a deletion that it served, its first pass included, which noted
    /// nothing, and after which nothing goes on.
    #[tokio::test]
    async fn a_last_pass_says_when_no_erasure_of_the_user_is_noted() {
        let due = "2026-01-01T00:02:05Z";
        for (noted, latest, said) in [
            (
                false,
                None,
                "no erasure of the user is noted, so none goes on",
            ),
            (true, None, "the erasure has finished"),
            (
                true,
                Some(Uuid::now_v7()),
                "the erasure goes on until its first pass and its latest last pass have succeeded, unless another run of this pass has ended it",
            ),
        ] {
            let users = Arc::new(InMemoryUserRepository::default());
            let ada = registered(&users).await;
            if noted {
                let erasure = begun(&users, ada).await;
                if let Some(pass) = latest {
                    assert!(
                        users
                            .set_latest_pass(UserId::from_uuid(ada), erasure, pass, true)
                            .await
                            .unwrap()
                    );
                }
            }
            let jobs = Arc::new(FakeJobs::new());
            let logged = Logged::default();

            handler(users.clone(), &jobs, Vec::new())
                .handle(&job(&last_pass(ada, due)))
                .with_subscriber(logged.subscriber())
                .await
                .unwrap();

            let erased = "a deleted user's data is erased in every module";
            assert_eq!(
                logged
                    .messages()
                    .into_iter()
                    .filter(|message| message.starts_with(erased))
                    .collect::<Vec<_>>(),
                [format!("{erased}; {said}")],
                "{noted}, {latest:?}"
            );
        }
    }

    /// Under the earlier release, Ada was deleted, and the last pass of that
    /// erasure, which names no pass, was left queued, or dead, past the
    /// upgrade. No record of that erasure was kept, so the same identity
    /// enrolled again, under the same id, and an admin deleted that account
    /// too. The earlier pass, run before the later erasure's first pass reads
    /// the record, as when an admin retries it from the dead jobs, erases as
    /// it did, but leaves that erasure going on, since it began after the
    /// earlier pass was due: its own first pass erases what the account made
    /// since, the files it made until it was deleted included, and queues
    /// its own last pass, which erases what came after and ends it (#279).
    #[tokio::test]
    async fn an_earlier_releases_last_pass_leaves_an_erasure_that_began_after_it_was_due_going_on()
    {
        let users = Arc::new(InMemoryUserRepository::default());
        // The account that the same identity made again, and what it wrote.
        let ada = registered(&users).await;
        let (files, orders) = (
            Arc::new(FakeUserEraser::new()),
            Arc::new(ModuleData::default()),
        );
        orders.write(ada);
        let jobs = Arc::new(FakeJobs::new());
        let handler = handler(
            users.clone(),
            &jobs,
            vec![("files", files.clone()), ("orders", orders.clone())],
        );
        let first = deleted(&users, &jobs, ada).await;
        // The last pass of a deletion a month before, as the earlier release
        // queued it.
        let earlier_due = "2025-12-01T00:02:05Z";
        let earlier = format!(
            r#"{{"userId":"{ada}","email":"ada@example.com","deletedAt":"2025-12-01T00:00:00Z","deletedBy":{{"kind":"user","id":"{ADMIN}"}},"lastPassAt":"{earlier_due}"}}"#
        );

        handler.handle(&try_of(&earlier, 2)).await.unwrap();
        // A request that began before the account was deleted writes for it
        // after that pass.
        orders.write(ada);
        handler.handle(&job(first.payload())).await.unwrap();

        assert!(
            !orders.holds(ada),
            "the later erasure's first pass erases what the account made since"
        );
        let [_, last] = jobs
            .enqueued()
            .try_into()
            .expect("the first pass, and the last pass that it queues");
        let due = "2026-01-01T00:02:05Z";
        assert_eq!(last.run_at(), Some(due.parse().unwrap()));
        orders.write(ada);
        handler.handle(&job(last.payload())).await.unwrap();
        assert!(!orders.holds(ada), "and its last pass what came after");
        assert_eq!(
            files.erased(),
            [
                erased(ada, earlier_due),
                erased(ada, DELETED_AT),
                erased(ada, due)
            ],
            "the files it made until it was deleted, and until its last pass was due, not only those until the earlier pass was due"
        );
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(true),
            "its own last pass ends it"
        );
    }

    #[tokio::test]
    async fn a_module_that_fails_holds_up_no_other_and_the_job_is_tried_again() {
        let jobs = Arc::new(FakeJobs::new());
        let (files, notifications) = (
            Arc::new(FakeUserEraser::down()),
            Arc::new(FakeUserEraser::new()),
        );
        let users = Arc::new(InMemoryUserRepository::default());
        let handler = handler(
            users.clone(),
            &jobs,
            vec![
                ("files", files.clone()),
                ("notifications", notifications.clone()),
            ],
        );
        let ada = Uuid::now_v7();

        let err = handler
            .handle(&job(&first_pass(ada, begun(&users, ada).await)))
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

        async fn address_of(&self, _: UserId) -> Result<Option<StoredAddress>, AppError> {
            Err(down())
        }

        async fn among(&self, _: &[UserId]) -> Result<Vec<UserId>, AppError> {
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

        async fn correct(
            &self,
            _: UserId,
            _: &Correction,
            _: &Change,
        ) -> Result<Option<Corrected>, AppError> {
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
        let erasures = Arc::new(InMemoryUserRepository::default());
        let handler = handler_with(
            Arc::new(AccountsDown),
            erasures.clone(),
            &jobs,
            vec![("identity", identity.clone()), ("orders", orders.clone())],
        );
        let ada = Uuid::now_v7();

        let err = handler
            .handle(&job(&first_pass(ada, begun(&erasures, ada).await)))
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
        let erasure = begun(&users, ada).await;
        let first = first_pass(ada, erasure);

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
        assert_eq!(
            last.payload(),
            last_pass_with_id(ada, due, erasure, pass_of(&last))
        );
        assert_eq!(
            erasure_of(&users, ada).await,
            Some(Erasure {
                id: erasure,
                first_pass_done: false,
                latest_pass: Some(pass_of(&last)),
                ended: false,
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
        let erasure = begun(&users, ada).await;
        let first = first_pass(ada, erasure);

        down.handle(&try_of(&first, 1)).await.unwrap_err();
        assert!(jobs.enqueued().is_empty(), "the account may still be there");
        up.handle(&try_of(&first, 2)).await.unwrap();

        let [last] = jobs.enqueued().try_into().expect("one last pass");
        assert_eq!(
            last.payload(),
            last_pass_with_id(ada, "2026-01-01T00:02:05Z", erasure, pass_of(&last))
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
        let clock = Arc::new(ManualClock::at(SystemClock.now()));
        let users = Arc::new(InMemoryUserRepository::with_clock(clock.clone()));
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
        let first = first_pass(ada, begun(&users, ada).await);
        down.handle(&try_of(&first, 1)).await.unwrap_err();
        up.handle(&try_of(&first, 2)).await.unwrap();
        let [earlier, later] = jobs
            .enqueued()
            .try_into()
            .expect("a last pass from each of the two tries");
        let register = RegisterUser::new(users.clone(), users.clone(), clock.clone(), LONGEST_RUN);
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
        // The erasure has finished, and the passes that read its record
        // before then have had their time: the same identity enrols again,
        // under the same id, as the provider flow registers it.
        clock.advance(SETTLE);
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

    /// Ada's deletion, as an admin asks for it: returns the first pass that
    /// it queues.
    async fn deleted(
        users: &Arc<InMemoryUserRepository>,
        jobs: &Arc<FakeJobs>,
        ada: Uuid,
    ) -> NewJob {
        DeleteUser::new(
            Arc::new(FakeAuthorizer::allow_all()),
            users.clone(),
            users.clone(),
            Arc::new(Programs::default()),
            Arc::new(Sessions::default()),
            jobs.clone(),
            Arc::new(FixedClock(DELETED_AT.parse().unwrap())),
        )
        .execute(&Actor::user(ADMIN), ada)
        .await
        .unwrap();
        jobs.enqueued().pop().expect("the first pass")
    }

    /// A first pass that runs again once its erasure has finished, as when
    /// its worker stopped before it could say that it had succeeded and the
    /// queue gave it to another, or a queue that delivers at least once
    /// delivered it again, erases nothing: the account that the same
    /// identity made since under the same id, the role it was given, and
    /// what it wrote stay, and no last pass is queued for it (#279).
    #[tokio::test]
    async fn a_first_pass_run_again_after_its_erasure_has_finished_erases_nothing() {
        let clock = Arc::new(ManualClock::at(SystemClock.now()));
        let users = Arc::new(InMemoryUserRepository::with_clock(clock.clone()));
        let ada = registered(&users).await;
        // As access's grants, and the orders module's rows.
        let (grants, orders) = (
            Arc::new(ModuleData::default()),
            Arc::new(ModuleData::default()),
        );
        grants.write(ada);
        orders.write(ada);
        let jobs = Arc::new(FakeJobs::new());
        let handler = handler(
            users.clone(),
            &jobs,
            vec![("access", grants.clone()), ("orders", orders.clone())],
        );
        let first = deleted(&users, &jobs, ada).await;
        handler.handle(&job(first.payload())).await.unwrap();
        let [_, last] = jobs
            .enqueued()
            .try_into()
            .expect("the first pass and its last");
        handler.handle(&job(last.payload())).await.unwrap();
        assert!(!grants.holds(ada) && !orders.holds(ada), "erased");
        // The erasure has finished, and the passes that read its record
        // before then have had their time: the same identity enrols again,
        // under the same id, as the provider flow registers it, and is
        // given a role.
        clock.advance(SETTLE);
        let again = RegisterUser::new(users.clone(), users.clone(), clock.clone(), LONGEST_RUN)
            .execute(RegisterUserInput {
                id: Some(ada),
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .expect("the same identity enrols again");
        assert_eq!(again.id, ada);
        grants.write(ada);
        orders.write(ada);

        // Claimed again once its worker's lease ran out, then delivered
        // again as a first try.
        for attempt in [2, 1] {
            handler
                .handle(&try_of(first.payload(), attempt))
                .await
                .unwrap();
        }

        assert!(
            users
                .find_by_id(UserId::from_uuid(ada))
                .await
                .unwrap()
                .is_some(),
            "the new account stays"
        );
        assert!(grants.holds(ada), "and so does the role it was given");
        assert!(orders.holds(ada), "and what it wrote");
        assert_eq!(jobs.enqueued().len(), 2, "no last pass is queued for it");
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(true),
            "and the erasure is not begun again"
        );
    }

    /// Once the latest last pass has ended the erasure, no pass of it
    /// erases: not that pass run again, as a queue that hands a job out
    /// twice may start a second copy after the first has ended, nor its
    /// first pass run again, while the record is kept, ended (#279).
    #[tokio::test]
    async fn a_pass_of_an_erasure_that_has_ended_erases_nothing() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let orders = Arc::new(ModuleData::default());
        let jobs = Arc::new(FakeJobs::new());
        let handler = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);
        let first = deleted(&users, &jobs, ada).await;
        handler.handle(&job(first.payload())).await.unwrap();
        let [_, last] = jobs
            .enqueued()
            .try_into()
            .expect("the first pass and its last");
        handler.handle(&job(last.payload())).await.unwrap();
        assert!(
            erasure_of(&users, ada)
                .await
                .is_some_and(|erasure| erasure.ended),
            "it has ended"
        );
        // Whatever holds the id now is not the one deleted.
        orders.write(ada);

        for pass in [&last, &first] {
            handler.handle(&try_of(pass.payload(), 2)).await.unwrap();
        }

        assert!(orders.holds(ada), "no pass erases");
        assert_eq!(jobs.enqueued().len(), 2, "and none queues another");
    }

    /// An eraser that, the first time a pass asks it, lets something happen
    /// while that pass is still erasing, then erases nothing itself.
    struct Meanwhile(Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>);

    impl Meanwhile {
        fn new(then: impl Future<Output = ()> + Send + 'static) -> Self {
            Self(Mutex::new(Some(Box::pin(then))))
        }
    }

    #[async_trait]
    impl UserEraser for Meanwhile {
        async fn erase_user(&self, _: &ErasedUser) -> Result<(), AppError> {
            let then = self.0.lock().unwrap().take();
            if let Some(then) = then {
                then.await;
            }
            Ok(())
        }
    }

    /// Two copies of the latest last pass run at once, as SQS may hand one
    /// message out twice, or RabbitMQ give out again that of a channel that
    /// closed while its handler ran. The second reads the record while the
    /// erasure goes on, and erases by the id for the rest of its try; the
    /// first ends the erasure meanwhile. The same identity enrolling then
    /// is refused, so the second makes no account that the rest of its try
    /// would erase, until the window has passed (#279).
    #[tokio::test]
    async fn the_id_stays_refused_while_a_copy_of_the_last_pass_that_read_the_record_first_still_erases()
     {
        let clock = Arc::new(ManualClock::at(SystemClock.now()));
        let users = Arc::new(InMemoryUserRepository::with_clock(clock.clone()));
        let ada = registered(&users).await;
        let grants = Arc::new(ModuleData::default());
        let jobs = Arc::new(FakeJobs::new());
        let one = handler(users.clone(), &jobs, vec![("access", grants.clone())]);
        let first = deleted(&users, &jobs, ada).await;
        one.handle(&job(first.payload())).await.unwrap();
        let [_, last] = jobs
            .enqueued()
            .try_into()
            .expect("the first pass and its last");
        let register = RegisterUser::new(users.clone(), users.clone(), clock.clone(), LONGEST_RUN);
        let enrolled = Arc::new(Mutex::new(None));
        let meanwhile = {
            let (payload, register, enrolled, grants) = (
                last.payload().to_owned(),
                register.clone(),
                enrolled.clone(),
                grants.clone(),
            );
            async move {
                one.handle(&job(&payload)).await.unwrap();
                let again = register
                    .execute(RegisterUserInput {
                        id: Some(ada),
                        email: "ada@example.com".to_owned(),
                        name: "Ada".to_owned(),
                    })
                    .await;
                if again.is_ok() {
                    // The account made again is given a role.
                    grants.write(ada);
                }
                *enrolled.lock().unwrap() = Some(again);
            }
        };
        let other = handler(
            users.clone(),
            &jobs,
            vec![
                ("identity", Arc::new(Meanwhile::new(meanwhile))),
                ("access", grants.clone()),
            ],
        );

        other.handle(&job(last.payload())).await.unwrap();

        let enrolled = enrolled.lock().unwrap().take().expect("it tried");
        let refused = enrolled.expect_err("refused while the other copy still erases");
        assert_eq!(refused.code(), "users.erasure_pending");
        assert_eq!(
            users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
            None
        );
        clock.advance(SETTLE - TimeDelta::microseconds(1));
        let refused = register
            .execute(RegisterUserInput {
                id: Some(ada),
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .expect_err("until a try that began before the end is over");
        assert_eq!(refused.code(), "users.erasure_pending");
        clock.advance(TimeDelta::microseconds(1));
        let back = register
            .execute(RegisterUserInput {
                id: Some(ada),
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .expect("then the same identity enrols again");
        assert_eq!(back.id, ada);
    }

    /// A first pass whose erasure the record does not name erases nothing:
    /// not the account that has the id now, which a request that failed
    /// before it queued its job left, nor what it holds, and it queues no
    /// last pass. The passes of the erasure that the record names erase it
    /// (#279).
    #[tokio::test]
    async fn a_first_pass_of_another_erasure_erases_nothing() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let orders = Arc::new(FakeUserEraser::new());
        let jobs = Arc::new(FakeJobs::new());
        let handler = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);
        begun(&users, ada).await;
        let noted = erasure_of(&users, ada).await;

        handler
            .handle(&job(&first_pass(ada, Uuid::now_v7())))
            .await
            .unwrap();

        assert!(orders.erased().is_empty(), "no module is asked");
        assert!(
            users
                .find_by_id(UserId::from_uuid(ada))
                .await
                .unwrap()
                .is_some(),
            "the account stays"
        );
        assert!(jobs.enqueued().is_empty(), "no last pass is queued");
        assert_eq!(
            erasure_of(&users, ada).await,
            noted,
            "and the erasure that the record names is left as it was"
        );
    }

    /// A first pass that an earlier release queued names no erasure: it
    /// notes one before the account goes, or takes up the one noted, and
    /// erases as it did, and its last pass belongs to that erasure. Run
    /// again once that erasure has finished, it notes another, and erases
    /// again, as it did before this release: nothing tells it apart from a
    /// first pass whose request noted none.
    #[tokio::test]
    async fn a_first_pass_that_an_earlier_release_queued_notes_its_erasure_and_erases_as_it_did() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let orders = Arc::new(ModuleData::default());
        orders.write(ada);
        let jobs = Arc::new(FakeJobs::new());
        let handler = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);

        handler.handle(&job(&payload(ada))).await.unwrap();

        assert_eq!(
            users.find_by_id(UserId::from_uuid(ada)).await.unwrap(),
            None
        );
        assert!(!orders.holds(ada));
        let [last] = jobs.enqueued().try_into().expect("its last pass");
        let erasure = erasure_in(&last);
        assert_eq!(
            erasure_of(&users, ada).await,
            Some(Erasure {
                id: erasure,
                first_pass_done: true,
                latest_pass: Some(pass_of(&last)),
                ended: false,
            }),
            "the erasure that it noted, which its last pass belongs to"
        );
        handler.handle(&job(last.payload())).await.unwrap();
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(true),
            "it has finished"
        );

        orders.write(ada);
        handler.handle(&try_of(&payload(ada), 2)).await.unwrap();

        assert!(!orders.holds(ada), "as before this release");
        let noted = erasure_of(&users, ada).await.expect("another erasure");
        assert_ne!(noted.id, erasure);
    }

    /// Registers an account under `ada`, as the provider flow does for an
    /// identity that enrols again.
    async fn enrol_again(register: &RegisterUser, ada: Uuid) -> Result<Uuid, AppError> {
        register
            .execute(RegisterUserInput {
                id: Some(ada),
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .map(|user| user.id)
    }

    /// During the upgrade: a first pass that the earlier release queued
    /// failed its first try there, which queued a last pass that names no
    /// pass, then failed again here, which noted the erasure and queued no
    /// last pass. That earlier last pass, run before the first pass has
    /// succeeded, erases as it did, but leaves the erasure going on: ended,
    /// the id would be freed, and the first pass's next try, which names no
    /// erasure, would note another and delete the account that the same
    /// identity made since. The id stays refused until that try has
    /// succeeded and the last pass that it queues has ended the erasure
    /// (#279).
    #[tokio::test]
    async fn an_earlier_releases_last_pass_leaves_going_on_an_erasure_whose_first_pass_has_not_succeeded()
     {
        let clock = Arc::new(ManualClock::at(SystemClock.now()));
        let users = Arc::new(InMemoryUserRepository::with_clock(clock.clone()));
        let ada = registered(&users).await;
        let orders = Arc::new(ModuleData::default());
        orders.write(ada);
        let jobs = Arc::new(FakeJobs::new());
        let down = handler(
            users.clone(),
            &jobs,
            vec![("orders", Arc::new(FakeUserEraser::down()))],
        );
        let up = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);
        let register = RegisterUser::new(users.clone(), users.clone(), clock.clone(), LONGEST_RUN);
        // What the first try, on the earlier release, queued.
        let earlier = last_pass(ada, "2026-01-01T00:02:00Z");

        down.handle(&try_of(&payload(ada), 2)).await.unwrap_err();
        assert!(
            jobs.enqueued().is_empty(),
            "a later try that fails queues none"
        );
        up.handle(&job(&earlier)).await.unwrap();

        assert!(!orders.holds(ada), "the earlier last pass erases as it did");
        let noted = erasure_of(&users, ada).await.expect("noted");
        assert!(!noted.ended, "the first pass has not succeeded: {noted:?}");
        clock.advance(SETTLE);
        let refused = enrol_again(&register, ada).await.unwrap_err();
        assert_eq!(refused.code(), "users.erasure_pending");

        up.handle(&try_of(&payload(ada), 3)).await.unwrap();
        let [last] = jobs
            .enqueued()
            .try_into()
            .expect("the last pass that the first queues as it succeeds");
        assert_eq!(erasure_in(&last), noted.id, "of the same erasure");
        up.handle(&job(last.payload())).await.unwrap();
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(true),
            "it ends the erasure"
        );
        clock.advance(SETTLE);
        assert_eq!(enrol_again(&register, ada).await.unwrap(), ada);
    }

    /// During a rollout from 0.2.0: a first pass that this release queued
    /// failed its first try on a worker of 0.2.0, which queued a last pass
    /// that names no pass, then fails its second try here, once the account
    /// is gone. The record names no last pass, so this try, though not the
    /// first, queues one. The earlier last pass then erases as it did, but
    /// ends nothing: what a request still running writes after it, the last
    /// pass that the first queues as it succeeds erases, and that pass ends
    /// the erasure. Ended by the earlier last pass, the erasure would have
    /// been finished for that try, which would have erased nothing and
    /// queued no last pass, and the write would have stayed (#279).
    #[tokio::test]
    async fn a_later_try_here_that_fails_once_the_account_is_gone_keeps_an_earlier_last_pass_from_ending_the_erasure()
     {
        let clock = Arc::new(ManualClock::at(SystemClock.now()));
        let users = Arc::new(InMemoryUserRepository::with_clock(clock.clone()));
        let ada = registered(&users).await;
        let orders = Arc::new(ModuleData::default());
        orders.write(ada);
        let jobs = Arc::new(FakeJobs::new());
        let down = handler(
            users.clone(),
            &jobs,
            vec![("orders", Arc::new(FakeUserEraser::down()))],
        );
        let up = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);
        let register = RegisterUser::new(users.clone(), users.clone(), clock.clone(), LONGEST_RUN);
        let erasure = begun(&users, ada).await;
        let first = first_pass(ada, erasure);
        // What its first try, on a worker of 0.2.0, queued.
        let earlier = last_pass(ada, "2026-01-01T00:02:00Z");

        down.handle(&try_of(&first, 2)).await.unwrap_err();
        up.handle(&job(&earlier)).await.unwrap();

        assert!(!orders.holds(ada), "the earlier last pass erases as it did");
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(false),
            "it ends nothing: the second try queued a last pass of this release"
        );
        // A request still running writes for her after it.
        orders.write(ada);
        up.handle(&try_of(&first, 3)).await.unwrap();
        let [queued, last] = jobs.enqueued().try_into().expect(
            "the last pass that the second try queued, and the one that the first pass queues as it succeeds",
        );
        assert_eq!(erasure_in(&queued), erasure);
        up.handle(&job(queued.payload())).await.unwrap();
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(false),
            "superseded, it ends nothing"
        );
        up.handle(&job(last.payload())).await.unwrap();
        assert!(
            !orders.holds(ada),
            "the latest last pass erases what was written after the earlier one"
        );
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(true),
            "and ends the erasure"
        );
        clock.advance(SETTLE);
        assert_eq!(enrol_again(&register, ada).await.unwrap(), ada);
    }

    /// What still happens, during a rollout from 0.2.0, in the order that
    /// this release cannot tell from a first pass that a worker of 0.2.0 ran
    /// to success: a first pass that this release queued fails its first
    /// try on a worker of 0.2.0, which queues a last pass that names no
    /// pass, and that last pass succeeds here before any try of the first
    /// pass has run here. The record names no last pass, as after a first
    /// pass that 0.2.0 ran to success, so that last pass ends the erasure.
    /// The first pass's next try then erases nothing and queues no last
    /// pass: what a request still running wrote after the earlier last pass
    /// ran stays, where on 0.2.0 that try would have queued a last pass to
    /// erase it. A limit of the rollout (ADR 0094).
    #[tokio::test]
    async fn an_earlier_releases_last_pass_that_runs_before_any_try_here_ends_the_erasure() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let orders = Arc::new(ModuleData::default());
        orders.write(ada);
        let jobs = Arc::new(FakeJobs::new());
        let up = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);
        let erasure = begun(&users, ada).await;
        // What the first try of the first pass, on a worker of 0.2.0,
        // queued, though it failed.
        let earlier = last_pass(ada, "2026-01-01T00:02:00Z");

        up.handle(&job(&earlier)).await.unwrap();

        assert!(!orders.holds(ada), "the earlier last pass erases as it did");
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(true),
            "and ends the erasure, as after a first pass that succeeded"
        );
        // A request still running writes for her after it.
        orders.write(ada);
        up.handle(&try_of(&first_pass(ada, erasure), 2))
            .await
            .unwrap();
        assert!(
            jobs.enqueued().is_empty(),
            "the first pass of an erasure that has ended queues no last pass"
        );
        assert!(orders.holds(ada), "so the write stays");
    }

    /// Two runs of a first pass that the earlier release queued, as a queue
    /// that hands a job out twice gives them: one succeeds and queues its
    /// last pass; the other, a later try, fails after it. The erasure goes
    /// on until that one has succeeded too, and queued the last pass that
    /// ends it: ended before, the id would be freed while that run still
    /// had tries to make, and its next one, which names no erasure, would
    /// note another and delete the account that the same identity made
    /// since (#279).
    #[tokio::test]
    async fn an_earlier_releases_first_pass_holds_its_erasure_while_a_run_of_it_has_not_succeeded()
    {
        let clock = Arc::new(ManualClock::at(SystemClock.now()));
        let users = Arc::new(InMemoryUserRepository::with_clock(clock.clone()));
        let ada = registered(&users).await;
        let jobs = Arc::new(FakeJobs::new());
        let down = handler(
            users.clone(),
            &jobs,
            vec![("orders", Arc::new(FakeUserEraser::down()))],
        );
        let orders = Arc::new(FakeUserEraser::new());
        let up = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);
        let register = RegisterUser::new(users.clone(), users.clone(), clock.clone(), LONGEST_RUN);

        up.handle(&try_of(&payload(ada), 1)).await.unwrap();
        down.handle(&try_of(&payload(ada), 2)).await.unwrap_err();
        let [one] = jobs
            .enqueued()
            .try_into()
            .expect("the last pass of the run that succeeded");
        up.handle(&job(one.payload())).await.unwrap();

        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(false),
            "the other run has not succeeded"
        );
        clock.advance(SETTLE);
        let refused = enrol_again(&register, ada).await.unwrap_err();
        assert_eq!(refused.code(), "users.erasure_pending");

        up.handle(&try_of(&payload(ada), 3)).await.unwrap();
        let [_, other] = jobs
            .enqueued()
            .try_into()
            .expect("and the last pass of the other, once it succeeds");
        up.handle(&job(other.payload())).await.unwrap();
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(true),
            "which ends the erasure"
        );
        clock.advance(SETTLE);
        assert_eq!(enrol_again(&register, ada).await.unwrap(), ada);
    }

    /// A first pass that the earlier release queued, tried first on this
    /// release, queues a last pass on that try, once the account is gone,
    /// though a module failed, as one that this release queued does
    /// (ADR 0074). A later try that fails leaves that last pass the latest:
    /// it erases what lands after the first pass while that keeps failing,
    /// and ends nothing, and the erasure goes on until a try of the first
    /// pass succeeds and queues the last pass that ends it.
    #[tokio::test]
    async fn a_later_try_of_an_earlier_releases_first_pass_that_fails_leaves_the_last_pass_of_its_first()
     {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let orders = Arc::new(ModuleData::default());
        let jobs = Arc::new(FakeJobs::new());
        let down = handler(
            users.clone(),
            &jobs,
            vec![("orders", Arc::new(FakeUserEraser::down()))],
        );
        let up = handler(users.clone(), &jobs, vec![("orders", orders.clone())]);

        down.handle(&try_of(&payload(ada), 1)).await.unwrap_err();
        let [queued] = jobs
            .enqueued()
            .try_into()
            .expect("the first try queues a last pass, once the account is gone");
        down.handle(&try_of(&payload(ada), 2)).await.unwrap_err();
        orders.write(ada);
        up.handle(&job(queued.payload())).await.unwrap();

        assert!(
            !orders.holds(ada),
            "the last pass that it queued erases what landed since"
        );
        let noted = erasure_of(&users, ada).await.expect("noted");
        assert!(!noted.ended && !noted.first_pass_done, "{noted:?}");
        assert_eq!(noted.latest_pass, Some(pass_of(&queued)));
        up.handle(&try_of(&payload(ada), 3)).await.unwrap();
        let [_, last] = jobs
            .enqueued()
            .try_into()
            .expect("the first pass queues the last as it succeeds");
        up.handle(&job(last.payload())).await.unwrap();
        assert_eq!(
            erasure_of(&users, ada).await.map(|erasure| erasure.ended),
            Some(true),
            "which ends the erasure"
        );
    }

    /// The erasures' store, which does not answer.
    struct ErasuresDown;

    #[async_trait]
    impl Erasures for ErasuresDown {
        async fn begin_erasure(
            &self,
            _: UserId,
            _: Uuid,
            _: Timestamp,
            _: Option<Uuid>,
        ) -> Result<Uuid, AppError> {
            Err(down())
        }

        async fn erasure(&self, _: UserId) -> Result<Option<Erasure>, AppError> {
            Err(down())
        }

        async fn set_latest_pass(
            &self,
            _: UserId,
            _: Uuid,
            _: Uuid,
            _: bool,
        ) -> Result<bool, AppError> {
            Err(down())
        }

        async fn end_erasure(&self, _: UserId, _: LastPass) -> Result<bool, AppError> {
            Err(down())
        }

        async fn holds(&self, _: UserId, _: TimeDelta) -> Result<bool, AppError> {
            Err(down())
        }

        async fn forget_ended(&self, _: TimeDelta, _: u32) -> Result<u64, AppError> {
            Err(down())
        }
    }

    /// The erasures' store, which ends no erasure, as when one of the id
    /// began after the pass was due, and then stops answering.
    struct EndsNoneThenDown;

    #[async_trait]
    impl Erasures for EndsNoneThenDown {
        async fn begin_erasure(
            &self,
            id: UserId,
            erasure: Uuid,
            at: Timestamp,
            pass: Option<Uuid>,
        ) -> Result<Uuid, AppError> {
            ErasuresDown.begin_erasure(id, erasure, at, pass).await
        }

        async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError> {
            ErasuresDown.erasure(id).await
        }

        async fn set_latest_pass(
            &self,
            id: UserId,
            erasure: Uuid,
            pass: Uuid,
            first_pass_done: bool,
        ) -> Result<bool, AppError> {
            ErasuresDown
                .set_latest_pass(id, erasure, pass, first_pass_done)
                .await
        }

        async fn end_erasure(&self, _: UserId, _: LastPass) -> Result<bool, AppError> {
            Ok(false)
        }

        async fn holds(&self, id: UserId, window: TimeDelta) -> Result<bool, AppError> {
            ErasuresDown.holds(id, window).await
        }

        async fn forget_ended(&self, window: TimeDelta, limit: u32) -> Result<u64, AppError> {
            ErasuresDown.forget_ended(window, limit).await
        }
    }

    /// A last pass that ends no erasure, and then cannot read whether one
    /// goes on, says so at WARN, rather than that the erasure goes on,
    /// which it cannot tell. It has erased all it would, so it succeeds.
    #[tokio::test]
    async fn a_last_pass_that_cannot_read_whether_its_erasure_goes_on_says_so() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let jobs = Arc::new(FakeJobs::new());
        let orders = Arc::new(FakeUserEraser::new());
        let logged = Logged::default();

        handler_with(
            users.clone(),
            Arc::new(EndsNoneThenDown),
            &jobs,
            vec![("orders", orders.clone())],
        )
        .handle(&job(&last_pass(ada, "2026-01-01T00:02:05Z")))
        .with_subscriber(logged.subscriber())
        .await
        .unwrap();

        assert_eq!(orders.erased().len(), 1);
        let erased = "a deleted user's data is erased in every module";
        assert_eq!(
            logged
                .messages()
                .into_iter()
                .filter(|message| message.starts_with(erased))
                .collect::<Vec<_>>(),
            [format!(
                "{erased}, but whether its erasure goes on could not be read"
            )]
        );
        assert_eq!(
            logged
                .at(tracing::Level::WARN)
                .into_iter()
                .filter(|message| message.starts_with(erased))
                .count(),
            1,
            "at WARN"
        );
    }

    /// While the erasure's record cannot be read, a first pass of this
    /// release cannot tell whether its erasure has finished: it fails its
    /// try, and erases nothing. One that an earlier release queued, which
    /// cannot note its erasure, leaves the account, which a note must come
    /// before, and the modules erase all the same, as when the account
    /// cannot be deleted.
    #[tokio::test]
    async fn a_pass_erases_no_account_while_the_record_of_its_erasure_cannot_be_read() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = registered(&users).await;
        let jobs = Arc::new(FakeJobs::new());
        let orders = Arc::new(FakeUserEraser::new());
        let handler = handler_with(
            users.clone(),
            Arc::new(ErasuresDown),
            &jobs,
            vec![("orders", orders.clone())],
        );

        let err = handler
            .handle(&job(&first_pass(ada, Uuid::now_v7())))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert!(orders.erased().is_empty(), "nothing is erased");

        let err = handler.handle(&job(&payload(ada))).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(orders.erased().len(), 1, "the modules erase all the same");

        assert!(
            users
                .find_by_id(UserId::from_uuid(ada))
                .await
                .unwrap()
                .is_some(),
            "the account stays"
        );
        assert!(jobs.enqueued().is_empty(), "no last pass is queued");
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
