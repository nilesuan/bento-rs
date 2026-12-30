use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeDelta, Timestamp};
use uuid::Uuid;

use crate::{Corrected, Correction, Email, StoredAddress, User, UserId};

/// Where users are kept. Implemented in `users-infrastructure` (Postgres and
/// in-memory); every implementation must behave the same.
#[async_trait]
pub trait UserRepository: Send + Sync {
    /// Stores a new user. Fails with [`UserError::EmailTaken`](crate::UserError::EmailTaken)
    /// if another user has the same email, and with an internal error if a
    /// user has the same id.
    async fn insert(&self, user: &User) -> Result<(), AppError>;

    async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError>;

    /// The address of the user with this id, whatever else is stored of
    /// them: all that a deletion needs. That nobody can read it any more is
    /// an answer, so that a user of whom nothing can be read can still be
    /// deleted.
    async fn address_of(&self, id: UserId) -> Result<Option<StoredAddress>, AppError>;

    /// Those of `ids` that users have, in any order, whatever else their rows
    /// hold.
    async fn among(&self, ids: &[UserId]) -> Result<Vec<UserId>, AppError>;

    async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError>;

    /// A page of users, newest first: by when they registered, then by id
    /// ([`TimeAndId`](kernel::TimeAndId)).
    async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError>;

    /// Deletes the user, and saves `change`, the record of the action that
    /// deleted them, in the same transaction (ADR 0049). Returns whether
    /// there was one: deleting a user who is gone already changes nothing,
    /// and saves no record.
    async fn delete(&self, id: UserId, change: &Change) -> Result<bool, AppError>;

    /// Puts `correction` in the place of the user's address or name, and
    /// saves `change`, the record of the action that did, in the same
    /// transaction. Returns what that left of them, or `None` for one who is
    /// not there, for whom it saves nothing. Fails with
    /// [`UserError::EmailTaken`](crate::UserError::EmailTaken) if another
    /// user has the address. It needs only the address of a user to give
    /// them another name, and neither to give them another address, so that
    /// a stored user of whom nothing can be read can be put right.
    async fn correct(
        &self,
        id: UserId,
        correction: &Correction,
        change: &Change,
    ) -> Result<Option<Corrected>, AppError>;
}

/// A deleted user's erasure, as [`Erasures`] keeps it (ADR 0094): from the
/// moment it begins until a while after it has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Erasure {
    /// The erasure's id, which its first pass carries: a pass of another
    /// erasure of the same user, or of one that has ended, erases nothing.
    pub id: Uuid,
    /// Whether the erasure's first pass has succeeded.
    pub first_pass_done: bool,
    /// The last pass queued the latest, the only one that erases: none
    /// until the first pass queues one, or, for an erasure that a first
    /// pass of an earlier release noted, one that no job carries until a
    /// run of that first pass queues its own ([`Erasures::begin_erasure`]).
    pub latest_pass: Option<Uuid>,
    /// Whether the erasure has ended: its latest last pass has succeeded
    /// after a first pass that has, or a last pass that an earlier release
    /// queued has, as [`Erasures::end_erasure`] says. No pass of it erases
    /// any more, and its record is kept only to refuse the id a while
    /// longer ([`Erasures::holds`]).
    pub ended: bool,
}

/// A last pass of an erasure that has succeeded, as
/// [`Erasures::end_erasure`] takes it (ADR 0094).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastPass {
    /// One that this release queued, by the id that it carries.
    Named(Uuid),
    /// One that an earlier release queued, which names no pass, by when it
    /// was due, its `lastPassAt`: it stands for an erasure that began
    /// before then, and erases what is found by address only until then.
    Unnamed(Timestamp),
}

/// The erasures of deleted users (ADR 0094). While one has not ended, no
/// account is made under the user's id, since a pass of it erases by that
/// id; and only its passes erase, its first pass and its latest last pass,
/// so that a pass that a later one superseded, or one of an erasure that
/// has ended, run late, changes nothing. Once it has ended, its record is
/// kept, ended, so that the id stays refused until every try of a pass
/// that read the record before then is over: [`holds`](Self::holds) tells,
/// by the store's own clock, so that instances whose clocks differ agree.
#[async_trait]
pub trait Erasures: Send + Sync {
    /// Notes that an erasure of the user `id` has begun, `at`, by the
    /// caller's clock, as `erasure`, a new id, unless one has begun and not
    /// ended, which it leaves as it is, when it began included: one that
    /// has ended, it replaces. With `pass`, it also makes `pass` the latest
    /// last pass of the erasure that has begun, in the same write, unless
    /// that erasure has one already and its first pass has not succeeded:
    /// for a first pass that an earlier release queued, a pass that no job
    /// carries, so that no last pass that names none ends the erasure
    /// ([`end_erasure`](Self::end_erasure)) until a run of that first pass
    /// has succeeded and queued its own. The one that it keeps ends nothing
    /// before then either, and, if a failed first try queued it, erases
    /// what lands after the first pass. Returns the id of the erasure that
    /// has begun: `erasure`, or that of the one that had, so that a
    /// deletion tried again, or two at once, share it.
    async fn begin_erasure(
        &self,
        id: UserId,
        erasure: Uuid,
        at: Timestamp,
        pass: Option<Uuid>,
    ) -> Result<Uuid, AppError>;

    /// The erasure of the user `id`, whether or not it has ended, while
    /// its record is kept.
    async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError>;

    /// Makes `pass` the latest last pass of the erasure `erasure` of the
    /// user `id`, and, if `first_pass_done`, notes that its first pass has
    /// succeeded; a first pass that has succeeded stays so. Returns whether
    /// it did: not once that erasure has ended, or for another, which it
    /// leaves as they are, and it never begins one.
    async fn set_latest_pass(
        &self,
        id: UserId,
        erasure: Uuid,
        pass: Uuid,
        first_pass_done: bool,
    ) -> Result<bool, AppError>;

    /// Ends the erasure of `id` once its last pass `pass` has succeeded, if
    /// it has not ended: a [`LastPass::Named`] one if it is its latest last
    /// pass and its first pass has succeeded; a [`LastPass::Unnamed`] one,
    /// which an earlier release queued, if no last pass is its latest and
    /// it began before that pass was due, to the microsecond. A later
    /// erasure of the id, such as that of an account made since under it
    /// and deleted in turn, is not the one that such a pass stands for, and
    /// its own passes end it. Notes when, by the store's own clock, and
    /// keeps the record. Returns whether it ended it.
    async fn end_erasure(&self, id: UserId, pass: LastPass) -> Result<bool, AppError>;

    /// Whether an erasure of the user `id` holds the id: it has not ended,
    /// or it ended less than `window` ago, by the store's own clock.
    async fn holds(&self, id: UserId, window: TimeDelta) -> Result<bool, AppError>;

    /// Deletes the records of up to `limit` erasures that ended `window`
    /// ago or more, by the store's own clock, and returns how many it
    /// deleted. Several callers at once delete other records.
    async fn forget_ended(&self, window: TimeDelta, limit: u32) -> Result<u64, AppError>;
}

/// The records of the users that were deleted, and of those corrected
/// (ADR 0049). Read only: nothing changes or deletes a record.
#[async_trait]
pub trait ChangeLog: Send + Sync {
    /// The changes that `filter` lists, the newest first, a page at a time.
    /// May lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError>;
}

/// Ends the sessions of a user whom the users module deletes, or gives
/// another address.
///
/// Users states what it needs in its own terms; it does not depend on the
/// module that signs users in. In the server, the identity module answers,
/// through a bridge (`framework/src/bridges/users.rs`).
#[async_trait]
pub trait UserSessions: Send + Sync {
    /// Ends every session of a user who is being deleted: each access token
    /// they hold is refused from now on, until it would have expired, and so
    /// is any that they still get. Fails when they cannot be ended. Ending
    /// them again does no harm.
    async fn end_all(&self, id: UserId) -> Result<(), AppError>;

    /// Ends every session of a user who has another address now, and every
    /// link in an email that they were sent, since whoever reads the old
    /// address may hold either (ADR 0186). Their password stays, and whoever
    /// signs in with it afterwards has a session as before. Fails when they
    /// cannot be ended. Ending them again does no harm.
    async fn end_with_links(&self, id: UserId) -> Result<(), AppError>;
}

/// Which ids are those of service accounts, the programs that sign in.
///
/// What somebody may do goes by their id alone, and Bento gives no person the
/// id of a program's account. So where a stored user has one, somebody else
/// wrote the one or the other: whoever got in as such a user would do what the
/// program may, and erasing them takes that away from it.
///
/// Users states what it needs in its own terms; it does not depend on the
/// module that keeps those accounts. In the server, the identity module
/// answers, through a bridge (`framework/src/bridges/users.rs`).
#[async_trait]
pub trait ServiceAccounts: Send + Sync {
    /// What there is of a service account with the id.
    async fn with_id(&self, id: UserId) -> Result<OfServiceAccount, AppError>;
}

/// What there is of a service account with a user's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfServiceAccount {
    /// Nothing says that there ever was one.
    Nothing,
    /// Only a record that one was made with it. It was deleted since, over
    /// the API, or by somebody in the database, where what it may do stays.
    /// Or there never was one: whoever can write to the database can add such
    /// a record about a person.
    Record,
    /// A row that does not count: somebody changed it, or added it.
    BrokenRow,
    /// One that counts, which nobody but the server makes while
    /// `APP_ENCRYPTION` is `on`.
    Account,
}
