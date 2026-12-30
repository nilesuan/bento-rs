use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, PoisonError, RwLock},
};

use async_trait::async_trait;
use kernel::{
    AppError, Change, ChangeFilter, Clock, Page, PageRequest, SystemClock, TimeDelta, Timestamp,
};
use users_domain::{
    ChangeLog, Corrected, Correction, Email, Erasure, Erasures, LastPass, StoredAddress, User,
    UserError, UserId, UserRepository,
};
use uuid::Uuid;

/// [`UserRepository`], [`ChangeLog`] and [`Erasures`] kept in memory, for
/// tests and for running the server without a database. Behaves like
/// [`PgUserRepository`](crate::PgUserRepository), with its own clock in the
/// place of the database's: the real one, unless
/// [`with_clock`](Self::with_clock) gives another.
#[derive(Clone)]
pub struct InMemoryUserRepository {
    /// The users, and the records of what was done to them, in one lock, so
    /// that a deletion or a correction and its record are saved together.
    state: Arc<RwLock<State>>,
    /// When an erasure ends, and how long ago, as the database's clock
    /// tells it in Postgres.
    clock: Arc<dyn Clock>,
}

impl InMemoryUserRepository {
    /// An empty store whose erasures end, and are measured, by `clock`.
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            state: Arc::default(),
            clock,
        }
    }
}

impl Default for InMemoryUserRepository {
    fn default() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }
}

impl fmt::Debug for InMemoryUserRepository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryUserRepository")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct State {
    users: Vec<User>,
    changes: Vec<Change>,
    /// The erasures, by the user's id.
    erasures: HashMap<UserId, Kept>,
}

impl State {
    /// Saves `change`, in the lock that what it records is done in.
    fn record(&mut self, change: &Change) -> Result<(), AppError> {
        if self.changes.iter().any(|existing| existing.id == change.id) {
            return Err(AppError::internal(format!(
                "a change with id {} exists",
                change.id
            )));
        }
        self.changes.push(change.clone());
        Ok(())
    }
}

/// An erasure, as the store keeps it: with when it began, by the caller's
/// clock, and when it ended, if it has, by the store's.
#[derive(Debug, Clone, Copy)]
struct Kept {
    erasure: Erasure,
    begun_at: Timestamp,
    ended_at: Option<Timestamp>,
}

#[async_trait]
impl UserRepository for InMemoryUserRepository {
    async fn insert(&self, user: &User) -> Result<(), AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let users = &mut state.users;
        if users.iter().any(|existing| existing.id() == user.id()) {
            return Err(AppError::internal(format!(
                "a user with id {} exists",
                user.id()
            )));
        }
        if users
            .iter()
            .any(|existing| existing.email() == user.email())
        {
            return Err(UserError::EmailTaken.into());
        }
        users.push(user.clone());
        Ok(())
    }

    async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let users = &state.users;
        Ok(users.iter().find(|user| user.id() == id).cloned())
    }

    async fn address_of(&self, id: UserId) -> Result<Option<StoredAddress>, AppError> {
        let user = self.find_by_id(id).await?;
        Ok(user.map(|user| StoredAddress::Known(user.email().clone())))
    }

    async fn among(&self, ids: &[UserId]) -> Result<Vec<UserId>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let known = state.users.iter().map(User::id);
        Ok(known.filter(|id| ids.contains(id)).collect())
    }

    async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let users = &state.users;
        Ok(users.iter().find(|user| user.email() == email).cloned())
    }

    async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let users = &state.users;
        // Newest first, in Postgres's order. Only the page's users are
        // copied.
        Ok(page
            .read(users.iter(), |user| crate::postgres::sort_key(user))?
            .map(User::clone))
    }

    async fn delete(&self, id: UserId, change: &Change) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let Some(index) = state.users.iter().position(|user| user.id() == id) else {
            return Ok(false);
        };
        state.record(change)?;
        state.users.remove(index);
        Ok(true)
    }

    async fn correct(
        &self,
        id: UserId,
        correction: &Correction,
        change: &Change,
    ) -> Result<Option<Corrected>, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        if let Correction::Email(email) = correction
            && state
                .users
                .iter()
                .any(|other| other.id() != id && other.email() == email)
        {
            return Err(UserError::EmailTaken.into());
        }
        if !state.users.iter().any(|user| user.id() == id) {
            return Ok(None);
        }
        state.record(change)?;
        for user in state.users.iter_mut().filter(|user| user.id() == id) {
            let (email, name) = match correction {
                Correction::Email(email) => (email, user.name()),
                Correction::Name(name) => (user.email(), name),
            };
            *user = User::restore(id, email.clone(), name.clone(), user.created_at());
        }
        Ok(Some(Corrected::Whole))
    }
}

#[async_trait]
impl ChangeLog for InMemoryUserRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let changes = state
            .changes
            .iter()
            .filter(|change| filter.matches(change))
            .cloned();
        page.read(changes, Change::sort_key)
    }
}

#[async_trait]
impl Erasures for InMemoryUserRepository {
    async fn begin_erasure(
        &self,
        id: UserId,
        erasure: Uuid,
        at: Timestamp,
        pass: Option<Uuid>,
    ) -> Result<Uuid, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let begun = Kept {
            erasure: Erasure {
                id: erasure,
                first_pass_done: false,
                latest_pass: None,
                ended: false,
            },
            begun_at: at,
            ended_at: None,
        };
        let kept = state.erasures.entry(id).or_insert(begun);
        if kept.erasure.ended {
            // One that has ended gives way to the new one.
            *kept = begun;
        }
        // Not in the place of one that a first try queued, or that another
        // run set, before any first pass has succeeded.
        if pass.is_some() && (kept.erasure.latest_pass.is_none() || kept.erasure.first_pass_done) {
            kept.erasure.latest_pass = pass;
        }
        Ok(kept.erasure.id)
    }

    async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.erasures.get(&id).map(|kept| kept.erasure))
    }

    async fn set_latest_pass(
        &self,
        id: UserId,
        erasure: Uuid,
        pass: Uuid,
        first_pass_done: bool,
    ) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let Some(kept) = state
            .erasures
            .get_mut(&id)
            .filter(|kept| kept.erasure.id == erasure && !kept.erasure.ended)
        else {
            return Ok(false);
        };
        kept.erasure.first_pass_done |= first_pass_done;
        kept.erasure.latest_pass = Some(pass);
        Ok(true)
    }

    async fn end_erasure(&self, id: UserId, pass: LastPass) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let Some(kept) = state.erasures.get_mut(&id).filter(|kept| {
            let erasure = kept.erasure;
            !erasure.ended
                && match pass {
                    LastPass::Named(pass) => {
                        erasure.first_pass_done && erasure.latest_pass == Some(pass)
                    }
                    // To the microsecond, as Postgres keeps and compares
                    // times.
                    LastPass::Unnamed(due) => {
                        erasure.latest_pass.is_none()
                            && kept.begun_at.trunc_subsecs(6) < due.trunc_subsecs(6)
                    }
                }
        }) else {
            return Ok(false);
        };
        kept.erasure.ended = true;
        kept.ended_at = Some(self.clock.now());
        Ok(true)
    }

    async fn holds(&self, id: UserId, window: TimeDelta) -> Result<bool, AppError> {
        let now = self.clock.now();
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.erasures.get(&id).is_some_and(|kept| {
            kept.ended_at
                .is_none_or(|at| !ended_long_enough(at, now, window))
        }))
    }

    async fn forget_ended(&self, window: TimeDelta, limit: u32) -> Result<u64, AppError> {
        let now = self.clock.now();
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let past: Vec<UserId> = state
            .erasures
            .iter()
            .filter(|(_, kept)| {
                kept.ended_at
                    .is_some_and(|at| ended_long_enough(at, now, window))
            })
            .map(|(id, _)| *id)
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect();
        for id in &past {
            state.erasures.remove(id);
        }
        Ok(u64::try_from(past.len()).unwrap_or(u64::MAX))
    }
}

/// Whether an erasure that ended `at` did so `window` ago or more, `now`:
/// to the microsecond, as Postgres keeps and compares times.
fn ended_long_enough(at: Timestamp, now: Timestamp, window: TimeDelta) -> bool {
    now.trunc_subsecs(6)
        .signed_duration_since(at.trunc_subsecs(6))
        >= window
}
